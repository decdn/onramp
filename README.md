# onramp

A reference onramp for [deCDN](https://github.com/decdn/decdn) sponsored
downloads. Your users download content from deCDN, and you pay for it. They
run one command, pass a check in the browser, and download. There is no
wallet, key or token for them to manage.

The onramp is the public part of that setup:

- a **gate page**, a Cloudflare Turnstile captcha, that a person passes
  before a download is paid for;
- the **installers**, `decdn.sh` (macOS, Linux) and `decdn.ps1` (Windows),
  that install `decdn` and run the download;
- the **hand-off**: once the gate passes, the onramp asks a
  [`decdn sponsor`](https://github.com/decdn/decdn) signer for a capability
  and holds it until the installer picks it up.

It is a reference app to fork, not a library: to gate on something else,
change the code.

```text
 user's machine                        ───────────────── your servers ─────────────────        chain
┌─────────────────┐ GET /v1/capability ┌──────────────────┐ POST /v1/capabilities ┌───────────────┐
│ decdn.sh / .ps1 │ ─────────────────▶ │ onramp           │ ────────────────────▶ │ decdn sponsor │ ──▶ PaymentPool
│ (throwaway key  │ ◀── installers ─── │ gate · hand-off  │    (bearer token)     │ signs         │     (your pool)
│  per download)  │                    │                  │                       │               │
└────────┬────────┘                    └─────────▲────────┘                       └───────────────┘
         │ decdn get                             │ POST /v1/fund (gate passed)
         ▼                                       │
    deCDN nodes                           user's browser
```

A *capability* is an EIP-712 grant signed by the pool owner: "key `S` may
spend up to `cap` from pool `P` until `expiry`", serialized as a `dcap1:`
token. Issuing one costs no transaction and locks no deposit per user.
`decdn sponsor` holds the key that owns your pool and signs capabilities for
callers holding its bearer token. It signs exactly the terms it is asked
for, so the onramp's configuration sets the cap and lifetime of every
capability, and the gate decides who gets one.

## Run it

1. Open a pool and run `decdn sponsor` next to it. Both are documented in
   [decdn](https://github.com/decdn/decdn). The onramp needs the signer's
   URL and its bearer token.
2. Get a Cloudflare Turnstile sitekey and secret for the hostname users will
   reach the onramp at.
3. Configure and start the onramp. With Docker, from `deploy/`:

   ```bash
   cp onramp.env.example onramp.env   # edit
   cp signer.env.example signer.env   # edit
   # put the secrets in secrets/ (see compose.yaml)
   docker compose up -d --build
   ```

   `compose.yaml` builds the onramp from this repository and runs it beside
   a `decdn sponsor` container (`ghcr.io/decdn/decdn`). Or build the binary
   (`cargo build --release`) and run it under systemd with
   [`deploy/systemd/onramp.service`](deploy/systemd/onramp.service).
4. Put TLS in front of the onramp (it listens on `127.0.0.1:8080` by
   default), then give users one line per download:

   ```bash
   curl -fsSL https://downloads.example.org/decdn.sh | sh -s -- get 'decdn:<hash>/?ns=<id>'
   ```

   ```powershell
   & ([scriptblock]::Create((irm https://downloads.example.org/decdn.ps1))) get 'decdn:<hash>/?ns=<id>'
   ```

The onramp reads the signer's `GET /v1/info` at startup, for the chain id
and `PaymentPool` it bakes into the installers, and exits if it can't. Start
the signer first, and run the onramp under a supervisor that restarts it.

## Configuration

Every setting is a flag and an `ONRAMP_*` environment variable
(`onramp --help`). Secrets can be given inline or as files (`*_FILE`);
prefer files.

| Variable | Default | Purpose |
|---|---|---|
| `ONRAMP_PUBLIC_URL` | required | The onramp's public base URL; baked into the installers. The Turnstile gate accepts only tokens for its host |
| `ONRAMP_SIGNER_URL` | `http://127.0.0.1:8090` | The `decdn sponsor` signer |
| `ONRAMP_SIGNER_TOKEN` / `_FILE` | required | The signer's bearer token |
| `ONRAMP_SPENDING_CAP_MICRO_USDC` | `5000000` ($5) | Cap of every capability, in micro-USDC; above zero |
| `ONRAMP_TTL_SECS` | `172800` (48 h) | Lifetime of every capability, in seconds; above zero |
| `ONRAMP_GOVERNANCE_CHAIN_ID` | required | Governance chain id (Ethereum L1) |
| `ONRAMP_GOVERNANCE_RPC_URL` | required | Public RPC endpoint users' `decdn` finds nodes and checks their signatures through, on the governance chain |
| `ONRAMP_CAPACITY_BOND_ADDR` | required | `CapacityBond` contract on the governance chain, for node discovery |
| `ONRAMP_POOL_RPC_URL` | required | Public RPC endpoint users' `decdn` pays through, on the payment chain of the signer's pool. The signer reports that chain's id |
| `ONRAMP_TURNSTILE_SITEKEY` | required | Cloudflare Turnstile sitekey |
| `ONRAMP_TURNSTILE_SECRET` / `_FILE` | required | Cloudflare Turnstile secret |
| `ONRAMP_DECDN_RELEASE`, `ONRAMP_DECDN_SUMS_SHA256` | required | `decdn` release the installers install (`v0.4.0` or later; the onramp refuses an older one), and the SHA-256 of its `SHA256SUMS` |
| `ONRAMP_BIND` | `127.0.0.1:8080` | Listen address |
| `ONRAMP_BRAND_NAME` | `deCDN` | Name on the gate page |
| `ONRAMP_GATE_TEMPLATE` | built-in | Your own gate page ([below](#your-own-gate-page)) |
| `ONRAMP_CLIENT_IP_HEADER` | TCP peer | Header your reverse proxy puts the client address in |
| `ONRAMP_FUND_RATE_PER_MIN` | `10` | `POST /v1/fund` per client (IPv4 address or IPv6 /64) per minute; 0 = off |
| `ONRAMP_POLL_RATE_PER_MIN` | `120` | `GET /v1/capability` per client (IPv4 address or IPv6 /64) per minute; 0 = off |
| `ONRAMP_RELEASES_BASE` | `https://github.com/decdn` | Where the installers download releases from |

Every value baked into the installers is checked at startup to hold no
character a quoted shell or PowerShell string could misread.

## How a download works

1. **Install.** `curl …/decdn.sh | sh -s -- get decdn:<hash>/` (or
   `decdn.ps1`) runs the script the onramp serves, with the onramp URL, the
   pinned `decdn` release and the download profile baked in: the governance
   chain (chain id, RPC URL, `CapacityBond`) and the payment chain (chain
   id, RPC URL, `PaymentPool`). The script downloads `decdn` from its pinned
   GitHub Release into `~/.local/bin` (Windows: `%LOCALAPPDATA%\decdn\bin`),
   checking the release's `SHA256SUMS` against the pinned digest and the
   archive against `SHA256SUMS`. A later run with the same pin downloads
   nothing.
2. **Key.** It makes a throwaway key with `decdn key-gen` under
   `~/.decdn/sponsored/downloads/<hash>/`, with a random password beside it.
3. **Gate.** It polls `GET /v1/capability?client=<key>`. While that answers
   `204`, it prints and opens `GET /fund?client=<key>`, the gate page, and
   waits up to 10 minutes. Once the person passes, the page posts
   `POST /v1/fund`; the onramp checks the proof, asks the signer for a
   capability with the configured terms, and holds the token for the
   script, which saves it and its expiry beside the key.
4. **Pull.** The script runs `decdn get <URI> --capability <token>` with
   the key. `decdn` finds nodes, pays them with vouchers signed by the
   throwaway key, and verifies every byte against the hash. Its
   `--data-dir`, `~/.decdn/sponsored/decdn/`, is shared across downloads so
   that a later one finds nodes faster.
5. **Done.** On success the download's state is deleted. On failure it is
   kept, so running the same command again resumes with the same key and
   capability, without the gate. A capability within about an hour of
   expiring is replaced by a fresh key and a new trip through the gate.

The `decdn:` URI names what to download, in the form `decdn get` takes:

| URI | Downloads |
|---|---|
| `decdn:<hash>/` | every file of the bundle whose manifest has this hash (without `-o`, into `./<hash>/`) |
| `decdn:<hash>/a/b.txt` | that one file of the bundle (without `-o`, to `./b.txt`) |
| `decdn:<hash>` | the blob with this hash, to the file `-o <file>` names |
| any with `?ns=<id>` | the same, routed to that deCDN namespace's origins |

The URI and every argument after it go to `decdn get` unchanged. Without
`-o`, `decdn get` picks the destination, refuses a hidden (`.`-prefixed)
path, and refuses to replace a file no earlier pull of the same entry left
there. Without `get`, the script only installs `decdn`.

The installers' arguments and the layout under `~/.decdn/sponsored/`
(`downloads/<hash>/` with `keystore.json`, `password`, `address`,
`capability` and `expiry`) are read by scripts already running on users'
machines, which resume an interrupted download from that layout. Keep them
stable in a fork that serves live downloads.

## HTTP API

| Route | Answer |
|---|---|
| `GET /decdn.sh`, `GET /decdn.ps1` | The installers |
| `GET /fund?client=0x…` | The gate page for that key |
| `POST /v1/fund` `{"client": "0x…", "proof": "…"}` | `200 {"token": "dcap1:…", "expiry": …}` once the gate passes; `403 gate_failed`, `429 rate_limited`, `500 internal`, `502 upstream` |
| `GET /v1/capability?client=0x…` | `200 {"token", "expiry"}`, or `204` while none is held |
| `GET /healthz` | `{"ok": true}` |

Errors are `{"error": "<code>"}`. `POST /v1/fund` is idempotent per key: a
key that holds a valid capability gets it back without a signer call.
Issued capabilities stay in memory for the hand-off (30 minutes at most). A
restart loses only hand-offs in flight; those users pass the gate again.

The onramp talks to the signer's API:

| Signer route | Onramp use |
|---|---|
| `GET /v1/info` (bearer) → `{"chain_id", "payment_pool"}` | once at startup |
| `POST /v1/capabilities` (bearer) `{"signer", "spending_cap", "ttl_secs"}` → `{"token", "spending_cap", "expiry"}` | once per passed gate without a held capability |

A signer answer of `400` or `401` means the onramp is misconfigured (a wrong
token or zero terms): the onramp logs it and answers `500 internal`. A
signer that is unreachable or answers `5xx` gives `502 upstream`.

## Fork it and change the gate

The gate lives in [`src/gate.rs`](src/gate.rs) and
[`assets/turnstile.html`](assets/turnstile.html). `TurnstileGate::page`
renders the page for a download key, and `TurnstileGate::verify` checks the
proof the page posts. To gate on a login session, a signed token from your
own site, or an allowlist, change those two and the page. The contract the
rest of the onramp relies on:

- the installer sends the person to `GET /fund?client=<key>`;
- once the check passes, the page posts
  `{"client": "<key>", "proof": "<proof>"}` to `POST /v1/fund`;
- `verify` answers `Ok(true)` to fund the key, `Ok(false)` to refuse it
  (`403`), and `Err` for the gate's own failure (`500`).

Bind each proof to the key it was made for, as the Turnstile gate does with
its cdata, so a check passed for one key cannot fund another.

### Your own gate page

`ONRAMP_GATE_TEMPLATE` replaces the built-in Turnstile page with your HTML
without a code change. These placeholders are substituted:

| Placeholder | Value |
|---|---|
| `{{CLIENT}}` | The download key's address (hex) |
| `{{SITEKEY}}` | `ONRAMP_TURNSTILE_SITEKEY` |
| `{{ACTION}}` | The gate's Turnstile action. Required: set `data-action="{{ACTION}}"` on the widget |
| `{{CDATA}}` | The download key's address, for the widget's cdata. Required: set `data-cdata="{{CDATA}}"` on the widget, which binds the token to that key |
| `{{BRAND_NAME}}` | `ONRAMP_BRAND_NAME`, HTML-escaped |

The onramp refuses to start with a template that lacks `{{ACTION}}` or
`{{CDATA}}`. A `200` from `POST /v1/fund` means the person can return to
their terminal. A `403` means the check refused the token, and a `429` means
the address sent too many requests this minute; a refresh and a new check
can pass after either. Any other status means the request or the service
failed.

## Security

| Secret | Where | Can do |
|---|---|---|
| Signer bearer token | the signer, the onramp | Get a capability for any key, with any terms |
| Turnstile secret | the onramp | Verify captcha tokens |
| A download key | the user's machine, one per download | Spend up to its capability's cap, until it expires |

What bounds a loss:

- **per capability:** its cap (`ONRAMP_SPENDING_CAP_MICRO_USDC`), until its
  expiry (`ONRAMP_TTL_SECS`);
- **in total:** the money behind the pool, as `decdn sponsor` funds it;
- **how many capabilities:** the gate, and the per-address rate limits. The
  rate limits slow one source down. A campaign that brings many addresses
  passes each per-address limit, and every capability it gets can spend its
  full cap, so size the pool's funding for that.

The Turnstile gate binds each token to one download key: the page sets the
widget's cdata to the key in its URL, and the onramp refuses a token whose
cdata names another key. Every response forbids framing, so another site
cannot embed the gate.

Hardening checklist:

- Keep the signer unreachable from the internet; only the onramp talks to
  it. `compose.yaml` keeps it on the compose network.
- Give secrets as files (`*_FILE`, systemd credentials, Docker secrets).
  `Debug` output never prints them.
- Pin releases: the installers check each release's `SHA256SUMS` against
  `ONRAMP_DECDN_SUMS_SHA256`, so a release asset replaced after you pinned
  it is refused.
- The onramp serves the installer itself, and users run it with `curl | sh`
  (or `irm | iex`). Whoever controls the onramp runs code on every machine
  that runs its installer. Protect the onramp host and its TLS certificate
  as you would a software release channel.

On the user's machine, the installer keeps each download's key, password,
capability and expiry under `~/.decdn/sponsored/downloads/<hash>/`, created
`0700` with files `0600` on Unix. The key holds no funds and is deleted once
the download succeeds. Every download signs with a fresh key, so nodes can't
link one download to another by identity. `decdn` verifies every byte
against the content hash, so a malicious node can't change what is
downloaded.

### Behind a reverse proxy

Terminate TLS in front of the onramp and set `ONRAMP_PUBLIC_URL` to what
users reach. Its host must be the host the browser shows on the gate page,
with no redirect to another host: Turnstile tokens are bound to it. If the
proxy is the only way in, set `ONRAMP_CLIENT_IP_HEADER` so the rate limits
and the gate see the real client address: `CF-Connecting-IP` behind
Cloudflare, or `X-Forwarded-For` (the right-most address counts, the one
your proxy appended). Without it, every request comes from the proxy's
address and all clients share one rate-limit budget. Don't set it if clients
can reach the onramp directly, since they could then choose their own
address.

The rate limits count an IPv4 address or an IPv6 /64 as one client, up to
100,000 clients a minute one by one. Past that, the rest share 1,024
budgets, each client assigned to one by a hash keyed per process, so a flood
of addresses neither grows memory nor gets around the limits. The
installers wait out a `429` and retry.

## Upgrades

Point `ONRAMP_DECDN_RELEASE` and `ONRAMP_DECDN_SUMS_SHA256` at a new `decdn`
release and restart the onramp. Every download runs the script the onramp
serves at that moment, so the next one installs the new `decdn`; the chain
and contract settings reach it the same way. A change to the signer's pool
needs an onramp restart.

## Development

```bash
cargo build
cargo clippy --all-targets --all-features -- -D warnings
cargo test
```

The tests run the onramp against a fake signer and a fake Turnstile
siteverify over HTTP (`src/test_support.rs`), and run `decdn.sh` under `sh`
against a stub `decdn`. The `decdn.ps1` tests run on Windows in CI only,
since the installer writes the user's `Path` in the registry.

Unit tests live in their own file (`src/foo/tests.rs` beside `src/foo.rs`).
Clippy denies `unwrap`, `expect`, `panic` and indexing outside tests.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.
