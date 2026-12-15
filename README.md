# onramp

A reference onramp for [deCDN](https://github.com/decdn/decdn) sponsored
downloads. Your users download content from deCDN, and you pay for it. They
run one command, pass a check in the browser, and download. There is no
wallet, key or token for them to manage.

The onramp is the public part of that setup:

- a **gate page**, an [ALTCHA](https://altcha.org) proof of work, that a
  browser solves before a download is paid for;
- the **installers**, `decdn.sh` (macOS, Linux) and `decdn.ps1` (Windows),
  that install `decdn` and run the download;
- the **hand-off**: once the gate passes, the onramp signs a capability with
  its pool issuer key and holds it until the installer picks it up.

It is a reference app to fork, not a library: to gate on something else,
change the code.

```text
 user's machine                        ─────────── your servers ───────────         chain
┌─────────────────┐ GET /v1/capability ┌──────────────────┐
│ decdn.sh / .ps1 │ ─────────────────▶ │ onramp           │  issuer check (every 5 min)
│ (throwaway key  │ ◀── installers ─── │ gate · signs ·   │ ──────────────────▶ PaymentPool
│  per download)  │                    │ hand-off         │                     (your pool)
└────────┬────────┘                    └─────────▲────────┘                          ▲
         │ decdn get                             │ POST /v1/fund (gate passed)       │ top-up
         ▼                                       │                     ┌──────────────┴───┐
    deCDN nodes                           user's browser               │ keeper           │
                                                                       │ decdn pool top-up│
                                                                       └──────────────────┘
```

A *capability* is an EIP-712 grant: "key `S` may spend up to `cap` from pool
`P` until `expiry`", serialized as a `dcap1:` token. Issuing one costs no
transaction and locks no deposit per user. The pool owner, or an *issuer*
the owner names on the `PaymentPool`, signs it. The onramp holds an issuer
key that holds no funds, and signs every capability with the terms in its
configuration. The gate decides who gets one.

A separate **keeper**, `decdn pool top-up --watch`, refills the pool from its
own wallet whenever the pool's balance runs low. It is its own process with
its own issuer key, best run on another machine: it needs only the payment
chain's RPC endpoint. The onramp and the keeper share nothing but the pool,
and the pool owner's key lives on neither.

## Run it

1. Open a pool with `decdn pool open` (see
   [decdn](https://github.com/decdn/decdn)), and note its id.
2. Make the onramp's issuer key, and name it an issuer of the pool from the
   owner's machine:

   ```bash
   decdn key-gen --output-dir issuer   # prints the key's eth address
   decdn pool set-issuer --pool-id <pool id> --issuer <issuer address>
   ```

   The onramp checks at startup that its key is an active issuer of the
   pool, and exits with this command in its error if it is not.
3. Make the keeper's key the same way, on the keeper's machine, and name it
   an issuer too. It is a second issuer, separate from the onramp's. Fund its
   wallet with USDC for top-ups and ETH for gas. The keeper refuses a pool its
   key neither owns nor issues for, which catches a mistyped pool id.
4. Configure and start the onramp. With Docker, from `deploy/`:

   ```bash
   cp onramp.env.example onramp.env   # edit
   # put the issuer keystore and password in secrets/ (see compose.yaml)
   docker compose up -d --build
   ```

   `compose.yaml` builds the onramp from this repository. Or build the
   binary (`cargo build --release`) and run it under systemd with
   [`deploy/systemd/onramp.service`](deploy/systemd/onramp.service).
5. Start the keeper on its machine. With Docker, from `deploy/keeper/`:

   ```bash
   cp keeper.env.example .env   # edit
   # put the keeper keystore and password in secrets/ (see compose.yaml)
   docker compose up -d
   ```

   [`deploy/keeper/compose.yaml`](deploy/keeper/compose.yaml) runs it from
   the `decdn` release image (`ghcr.io/decdn/decdn`). Or install `decdn`
   from a release and run
   [`deploy/systemd/decdn-keeper.service`](deploy/systemd/decdn-keeper.service).
6. Put TLS in front of the onramp (it listens on `127.0.0.1:8080` by
   default), then give users one line per download:

   ```bash
   curl -fsSL https://downloads.example.org/decdn.sh | sh -s -- get 'decdn:<hash>/?ns=<id>'
   ```

   ```powershell
   & ([scriptblock]::Create((irm https://downloads.example.org/decdn.ps1))) get 'decdn:<hash>/?ns=<id>'
   ```

At startup the onramp reads the payment chain's id from
`ONRAMP_POOL_RPC_URL`, for the capability signatures and the installers, and
checks that its key is an active issuer of the pool. It exits if either
fails, so run it under a supervisor that restarts it. It rechecks the key
every five minutes while it runs. Once the owner revokes the key, the onramp
signs nothing more and `POST /v1/fund` answers `500`, until the owner names
the key again. A failed recheck keeps the last answer. Errors name the RPC
endpoint by host only, so a provider URL with an API key in its path stays
out of the logs.

## Configuration

Every setting is a flag and an `ONRAMP_*` environment variable
(`onramp --help`). The issuer password can be given inline or as a file
(`_FILE`); prefer the file.

| Variable | Default | Purpose |
|---|---|---|
| `ONRAMP_PUBLIC_URL` | required | The onramp's public base URL; baked into the installers |
| `ONRAMP_POOL_ID` | required | The pool capabilities draw from (`0x…`, 32 bytes) |
| `ONRAMP_PAYMENT_POOL_ADDR` | required | `PaymentPool` contract on the payment chain |
| `ONRAMP_ISSUER_KEYSTORE` | required | The issuer key, as an Ethereum keystore file (`decdn key-gen` writes one) |
| `ONRAMP_ISSUER_PASSWORD` / `_FILE` | required | The keystore's password |
| `ONRAMP_SPENDING_CAP_MICRO_USDC` | `5000000` ($5) | Cap of every capability, in micro-USDC; above zero |
| `ONRAMP_TTL_SECS` | `172800` (48 h) | Lifetime of every capability, in seconds; above zero |
| `ONRAMP_GOVERNANCE_CHAIN_ID` | required | Governance chain id (Ethereum L1) |
| `ONRAMP_GOVERNANCE_RPC_URL` | required | Public RPC endpoint users' `decdn` finds nodes and checks their signatures through, on the governance chain |
| `ONRAMP_CAPACITY_BOND_ADDR` | required | `CapacityBond` contract on the governance chain, for node discovery |
| `ONRAMP_POOL_RPC_URL` | required | Public RPC endpoint of the pool's payment chain. Users' `decdn` pays through it; the onramp reads the chain id and checks its issuer key through it, at startup and every five minutes |
| `ONRAMP_DECDN_RELEASE`, `ONRAMP_DECDN_SUMS_SHA256` | required | `decdn` release the installers install (`v0.4.0` or later; the onramp refuses an older one), and the SHA-256 of its `SHA256SUMS` |
| `ONRAMP_ALTCHA_COST` | `5000` | PBKDF2 iterations per attempt of the proof of work; above zero ([below](#the-gate)) |
| `ONRAMP_ALTCHA_WIDGET_URL` | `/assets/altcha-3.9.0.min.js` | The ALTCHA widget script the gate page loads: the onramp's own copy, another path on your host, or an `http(s)` URL |
| `ONRAMP_BIND` | `127.0.0.1:8080` | Listen address |
| `ONRAMP_BRAND_NAME` | `deCDN` | Name on the gate page |
| `ONRAMP_GATE_TEMPLATE` | built-in | Your own gate page ([below](#your-own-gate-page)) |
| `ONRAMP_CLIENT_IP_HEADER` | TCP peer | Header your reverse proxy puts the client address in |
| `ONRAMP_FUND_RATE_PER_MIN` | `10` | `POST /v1/fund` per client (IPv4 address or IPv6 /64) per minute; 0 = off |
| `ONRAMP_POLL_RATE_PER_MIN` | `120` | `GET /v1/capability` and `GET /v1/altcha` together, per client (IPv4 address or IPv6 /64) per minute; 0 = off |
| `ONRAMP_RELEASES_BASE` | `https://github.com/decdn` | Where the installers download releases from |

Every value baked into the installers is checked at startup to hold no
character a quoted shell or PowerShell string could misread.

The keeper's settings live in [`deploy/keeper/keeper.env.example`](deploy/keeper/keeper.env.example):
the pool, the low-water balance below which it tops up, the amount of each
top-up, and how often it checks. `decdn pool top-up --help` lists them all.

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
   waits up to 10 minutes. The page fetches a challenge for that key from
   `GET /v1/altcha`, the widget solves it, and the page posts the solution to
   `POST /v1/fund`. The onramp checks it, signs a capability with the
   configured terms, and holds the token for the script, which saves it and
   its expiry beside the key.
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
| `GET /assets/altcha-3.9.0.min.js` | The ALTCHA widget script, cached as immutable |
| `GET /v1/altcha?client=0x…` | An ALTCHA challenge bound to that key; `400 bad_request`, `429 rate_limited` |
| `POST /v1/fund` `{"client": "0x…", "proof": "…"}` | `200 {"token": "dcap1:…", "expiry": …}` once the gate passes; `403 gate_failed`, `429 rate_limited`, `500 internal` |
| `GET /v1/capability?client=0x…` | `200 {"token", "expiry"}`, or `204` while none is held |
| `GET /healthz` | `{"ok": true}` |

Errors are `{"error": "<code>"}`. `POST /v1/fund` is idempotent per key: a
key that holds a valid capability gets the same one back. Issued
capabilities stay in memory for the hand-off (30 minutes at most). A
restart loses only hand-offs in flight; those users pass the gate again.

## The gate

The built-in gate is [ALTCHA](https://altcha.org)'s proof of work, served
and checked by the onramp itself: no third-party service sees your users,
and there is no account or secret to configure.

- `GET /v1/altcha` signs a challenge with an HMAC key the onramp draws at
  startup. Each challenge names the download key, carries a random salt and
  nonce, and expires after 5 minutes.
- The widget searches for a counter whose PBKDF2-SHA256 hash, at
  `ONRAMP_ALTCHA_COST` iterations, starts with one zero byte: about 256
  attempts on average. At the default cost that takes a browser a second or
  two.
- `POST /v1/fund` checks the signature, the expiry, the key, and the
  solution, then records the challenge as passed. A challenge passes once.

A restart draws a new HMAC key, so challenges issued before it no longer
pass; the page fetches a new one on reload.

ALTCHA proves work, not that a person is present. It prices each
capability in CPU time, so raise `ONRAMP_ALTCHA_COST` to make each one
dearer. The rate limits and the pool's funding bound the rest
([Security](#security)).

The onramp serves the widget itself: `assets/altcha-3.9.0.min.js` is
ALTCHA's MIT-licensed release 3.9.0 (`assets/altcha-LICENSE.txt`), byte for
byte as npm publishes it, and a test pins its SHA-256. The gate page loads
nothing from another host. To move to a new ALTCHA release, replace the file
and update its name in `routes::WIDGET` and the digest in
`src/gate/tests.rs` together.

### Fork it and change the gate

The gate lives in [`src/gate.rs`](src/gate.rs) and
[`assets/altcha.html`](assets/altcha.html). `AltchaGate::page` renders the
page for a download key, `AltchaGate::challenge` makes a challenge, and
`AltchaGate::verify` checks the proof the page posts. To gate on a login
session, a signed token from your own site, or an allowlist, change those
and the page. The contract the rest of the onramp relies on:

- the installer sends the person to `GET /fund?client=<key>`;
- once the check passes, the page posts
  `{"client": "<key>", "proof": "<proof>"}` to `POST /v1/fund`;
- `verify` answers `Ok(true)` to fund the key, `Ok(false)` to refuse it
  (`403`), and `Err` for the gate's own failure (`500`).

Bind each proof to the key it was made for, as the ALTCHA gate does in its
signed challenge, so a check passed for one key cannot fund another.

### Your own gate page

`ONRAMP_GATE_TEMPLATE` replaces the built-in page with your HTML without a
code change. These placeholders are substituted:

| Placeholder | Value |
|---|---|
| `{{CLIENT}}` | The download key's address (hex) |
| `{{CHALLENGE_URL}}` | `/v1/altcha?client=<key>`. Required: set `challenge="{{CHALLENGE_URL}}"` on the `<altcha-widget>`, which binds the challenge to that key |
| `{{WIDGET_URL}}` | `ONRAMP_ALTCHA_WIDGET_URL`, HTML-escaped, for the widget's `<script>` |
| `{{BRAND_NAME}}` | `ONRAMP_BRAND_NAME`, HTML-escaped |

The onramp refuses to start with a template that lacks `{{CHALLENGE_URL}}`.
The widget fires `statechange` with `detail.state === "verified"` and the
proof in `detail.payload`. A `200` from `POST /v1/fund` means the person can
return to their terminal. A `403` means the gate refused the proof, and a
`429` means the address sent too many requests this minute; a reload and a
new challenge can pass after either. Any other status means the request or
the service failed.

## Security

| Secret | Where | Can do |
|---|---|---|
| Pool owner key | the owner's machine only | Everything on the pool, including naming and revoking issuers |
| Onramp issuer key | the onramp | Sign a capability for any key, with any terms, while it is an issuer and through the dispute window after its revocation; holds no funds |
| Keeper wallet | the keeper | Top the pool up from its own balance |
| A download key | the user's machine, one per download | Spend up to its capability's cap, until it expires |

What bounds a loss:

- **per capability:** its cap (`ONRAMP_SPENDING_CAP_MICRO_USDC`), until its
  expiry (`ONRAMP_TTL_SECS`);
- **in total:** the pool's balance, plus what is left in the keeper's
  wallet to top it up with. Fund the keeper's wallet with only what you are
  willing to spend;
- **how many capabilities:** the gate's proof of work, and the per-address
  rate limits. The rate limits slow one source down. A campaign that brings
  many addresses and CPU passes each per-address limit, and every capability
  it gets can spend its full cap, so size the pool's funding for that.

If the onramp host is breached, revoke its issuer key from the owner's
machine (`decdn pool revoke-issuer`). Revocation takes full effect when the
pool's dispute window ends. Until then, a node can still register any
capability the key signs, including new ones a thief signs after the
revocation. Each capability registered by then stays valid until its own
expiry. Both are bounded by their caps and the pool's balance. To stop the
spending sooner, stop the keeper, so the pool is not refilled. Every
response forbids framing, so another site cannot embed the gate.

Hardening checklist:

- Keep the pool owner's key off both hosts; the onramp and the keeper need
  only issuer keys.
- Give the keeper a key of its own, so a thief on the onramp host cannot
  sign top-ups from the keeper's wallet. A stolen onramp key still drains
  the pool through capabilities, and the keeper refills the pool from its
  wallet while it runs; the wallet's balance is what bounds that.
- Give the keystores and passwords as files (`_FILE`, systemd credentials,
  Docker secrets). `Debug` output never prints the key.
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
users reach. If the proxy is the only way in, set `ONRAMP_CLIENT_IP_HEADER`
so the rate limits see the real client address: `CF-Connecting-IP` behind
Cloudflare, or `X-Forwarded-For` (the right-most address counts, the one
your proxy appended). Without it, every request comes from the proxy's
address and all clients share one rate-limit budget. Don't set it if clients
can reach the onramp directly, since they could then choose their own
address.

The rate limits count an IPv4 address or an IPv6 /64 as one client, up to
100,000 clients a minute one by one. Past that, the rest share 1,024
budgets, each client assigned to one by a hash keyed per process, so a flood
of addresses neither grows memory nor gets around the limits. The
installers wait out a `429` and retry. The gate remembers at most 100,000
passed challenges, each until it expires.

## Upgrades

Point `ONRAMP_DECDN_RELEASE` and `ONRAMP_DECDN_SUMS_SHA256` at a new `decdn`
release and restart the onramp. Every download runs the script the onramp
serves at that moment, so the next one installs the new `decdn`; the chain
and contract settings reach it the same way. A change of pool, or of issuer
key, needs an onramp restart.

## Development

```bash
cargo build
cargo clippy --all-targets --all-features -- -D warnings
cargo test
```

The tests run the onramp against a fake payment-chain RPC over HTTP
(`src/test_support.rs`), solve its ALTCHA challenges in-process, and run
`decdn.sh` under `sh` against a stub `decdn`. The test vectors of
[decdn ADR 003](https://github.com/decdn/decdn/blob/main/adr/003-payments.md#capability-token-dcap1)
pin the `dcap1:` token format ([`src/issuer/tests.rs`](src/issuer/tests.rs)). The `decdn.ps1` tests run on
Windows in CI only, since the installer writes the user's `Path` in the
registry.

Unit tests live in their own file (`src/foo/tests.rs` beside `src/foo.rs`).
Clippy denies `unwrap`, `expect`, `panic` and indexing outside tests.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.
