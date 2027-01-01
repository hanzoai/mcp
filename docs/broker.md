# The local tool and connection broker

hanzoai/mcp#72 (epic hanzo-inc/app#562). Rust runtime only (`rust/src/broker/`); reached as
`hanzo resource=broker action=<...>`, so the 19-tool surface is unchanged.

It does four things:

1. **Installs a signed local MCP server in one call**, verifying it completely before a byte is
   copied, and re-verifying it from disk just before every call.
2. **Runs it in a sandbox**: no network, no inherited environment, the broker's state and the
   person's home out of sight, the package read-only.
3. **Asks a person** before an agent may call it or use a connection, for exactly that release,
   and records the answer.
4. **Uses outside accounts through Hanzo Cloud's connection broker**, so the OAuth token never
   reaches this machine, an agent, a prompt or a log.

Every decision is a receipt on a hash-chained audit trail.

## The contracts it implements

Nothing here is a second vocabulary. It implements:

| what | contract |
|---|---|
| package manifest | HIP-1335's one listing manifest (`kind: plugin`, `name`, `version`, `title`, `summary`, `publisher`, `permissions`, `artifact`), plus the amendment below |
| canonical form and digests | HIP-1471 §3: RFC 8785 (JCS) over integers and NFC strings, duplicate members refused on the text; reproduces HIP-1471's `digest-vectors.json` byte for byte (`rust/tests/test_canonical_json.rs`) |
| permissions | HIP-1335's one vocabulary: `read:<app>`, `write:<app>`, `spend`, `sandbox`, `connector:<provider>`, `network:<host>` (HIP-1471 `#/$defs/grant`) |
| a grant | HIP-1335's delegation: narrower than the listing's ask, to one agent, for one release, with an expiry |
| modes | HIP-1471 §7: `local`, `hybrid`, `sovereign`, `cloud` |
| secrets | HIP-1471 §2.11 declarations by name; values at HIP-0136's `<org>/<app>/<NAME>@<env>` |
| what cannot run here | HIP-1471's "disable, don't fail": the listing installs, its tools that need it report why they are unavailable |
| dependencies | HIP-1471 `listingRef` (`listing`, `version`, `digest`) |
| connections | hanzoai/cloud `plugin/provider` (`/v1/provider/connection`, `/v1/provider`), through the fleet's `provider` subsystem |

## For the person

Hanzo Desktop's buttons run these; they also work in a terminal.

```bash
hanzo-mcp broker trust acme <base64 ed25519 public key> --name "Acme"
```

```bash
hanzo-mcp broker install ./notes-1.0.0
```

```bash
hanzo-mcp broker requests
```

```bash
hanzo-mcp broker approve req_0a1b2c3d4e5f --ttl-secs 86400
```

```bash
hanzo-mcp broker revoke assistant --listing notes --permission read:notes
```

```bash
hanzo-mcp broker mode hybrid
```

```bash
hanzo-mcp broker audit
```

Also: `deny <request>`; `revoke <agent>` with no `--permission` (everything that agent holds);
`untrust <key>` (listings it signed stop running); `uninstall <listing>` (registry entry, every
grant on it, its files); `disconnect <provider>` (for every agent, here and in the cloud);
`status`. `install` of an older version than the active one is a rollback, which only a person
may do.

## For the agent

| action | what it does |
|---|---|
| `status`, `trust`, `audit` | the mode, the trusted publishers, the audit chain |
| `discover` | every installed listing, re-verified now: verified or why not, what is disabled here and why, its tools and what each needs |
| `install {path}` | verify and install a signed package (it can then do nothing until a person grants) |
| `request {listing?, permissions, reason, ttlSecs?}` | ask a person; for a listing, a subset of what it asks (the person is shown the secrets a `sandbox` grant releases); with no listing, `connector:<provider>`; `ttlSecs` 1 second to a year |
| `grants`, `revoke {listing?, permission}` / `revoke {request}` | its own grants; dropping one needs no approval |
| `call {listing, name, arguments}` | run one MCP tool of an installed listing in the sandbox |
| `connections`, `connect`, `poll`, `reconnect`, `disconnect`, `use {provider, op, input}` | connections through Hanzo Cloud; `reconnect` and `disconnect` need the agent's own `connector:<provider>` grant |

The agent is the one the MCP process was started for (`HANZO_AGENT_ID`); a tool argument cannot
name another. A grant to one agent is not a grant to any other. Clients that do not set
`HANZO_AGENT_ID` all act as `default`, so per-agent delegation needs each agent's MCP process
started with its own id.

## Install rules

- Signature by a trusted key, every file listed with its sha256, nothing unlisted, no symlinks,
  no path that climbs out, no credential-shaped string anywhere, HIP-1335 vocabulary only, a
  `sandbox` ask (it runs code), dependencies present.
- A listing name belongs to the publisher and key that first installed it (`NAME_TAKEN`), and
  stays theirs after an uninstall: its secrets live under that name (HIP-0136), and another
  publisher must never inherit them. A trusted key can still claim a name nobody has installed
  yet; trust a key only for publishers you mean.
- A version is immutable: another manifest or other files under an installed version is
  `VERSION_CONFLICT`.
- An agent cannot install an older version than the active one (`DOWNGRADE`); a person can.

## What a call checks, in order

1. The listing is installed, and its files **and** manifest on disk are exactly what was
   installed (`DIGEST_MISMATCH`, `CHANGED`), signed by a key trusted now.
2. Its dependencies are present (`MISSING_DEPENDENCY`).
3. The tool is one the manifest declares (`UNKNOWN_TOOL`).
4. Nothing it needs is unavailable here (`DISABLED`, with HIP-1471 reasons such as
   `egress-closed:network:api.example.com`).
5. This agent holds `sandbox` and the tool's permissions on **this release**, unexpired
   (`PERMISSION_DENIED`, naming what is missing). A new version is a new consent.
6. Each declared secret resolves; a required one that does not blocks this listing only
   (`SECRET_UNAVAILABLE`, naming its path).
7. Re-verified once more, then started in the sandbox (`SANDBOX_UNAVAILABLE` if the machine
   cannot sandbox; never run with less).

The answer is scrubbed of the secrets it was given and of anything credential-shaped, and a
receipt is written. Nothing that changes state, runs a tool or acts on an outside account starts
unless the audit trail can take a receipt (`AUDIT_UNAVAILABLE`). A crash between writing a
receipt and writing `audit.head` makes the next check report the head as out of step.

## The sandbox

Linux: `unshare --user --map-current-user --net --mount --pid --fork` builds a root for the tool
with a fresh PID-isolated `/proc`, then a second, unmapped user and mount namespace runs it
chrooted there. The root is:

- the whole filesystem **read-only** (a recursive read-only bind of `/`), so nothing on the
  machine is writable, whoever the broker runs as, root included;
- empty filesystems over the person's home, the broker's root (consent, trust, other tools,
  the audit trail), `/home`, `/root`, `/tmp`, `/var/tmp`, `/dev/shm`, `/mnt`, `/media`, `/srv`,
  `/opt`, `/sys` and `/run` (session bus, keyring, sockets);
- the package, read-only, at `/run/hanzo/pkg`;
- the listing's own data directory at `/run/hanzo/data`, the one writable place, which is its
  `HOME`, `TMPDIR` and working directory;
- a `/dev` of its own, read-only, holding only `null`, `zero`, `full`, `random`, `urandom`,
  `tty` and a private `devpts`: no host terminal, console, kernel log or other device.

There is no network. Because the tool runs in a less privileged namespace than the one that
built this, the kernel locks the mounts, and with no id mapping it keeps no capabilities across
`exec`. So it cannot unmount a cover, remount anything read-write, or leave the chroot. Tested
from inside the tool: `umount`, `mount -o remount,rw`, and writes to `/etc`, `/usr`, `/var`,
the workspace, `/dev`, the broker's state and its own package are all refused. Other processes'
`/proc/<pid>/environ` is refused (87 of 87 here). `/proc/self/mountinfo` still names the real
paths behind the mounts, which are hidden.

The environment is built from nothing: a system `PATH` plus the required program's directory,
`HOME`, `TMPDIR`, `LANG`, `PYTHONDONTWRITEBYTECODE`, the manifest's non-secret `env`, and the
declared secrets. Requires util-linux 2.39 or newer, kernel 5.12 or newer (recursive read-only
bind) and unprivileged user namespaces. A machine without them refuses local tools.

macOS: strict `(deny default)` `sandbox-exec` profile with network and Mach IPC denied,
`/private/tmp`, `/Users/Shared`, `/private/var/folders`, the person's home and the broker's root
denied, minimal read-only system runtime paths, the package read-only, and the data directory
read-write; verified at startup by a live fail-closed probe.

Windows: no sandbox yet, so local tools refuse to run.

## Modes

| mode | local tools | connections | secrets from |
|---|---|---|---|
| `local` (the default until a person chooses) | sandboxed; `network:` tools disabled (`egress-closed`) | off (`DISABLED_IN_MODE`) | device keychain |
| `hybrid` | sandboxed; `network:` tools disabled (`egress-unsupported`) | through Hanzo Cloud, per grant | device keychain |
| `sovereign` | as hybrid | off: Hanzo Cloud's broker is a Hanzo-hosted dependency | the operator's KMS: refused unless `HANZO_KMS_URL` names a host outside `hanzo.ai`. The lookup goes through the same `kms_get_secret` as `vault`, which tries the `hanzo kms` CLI first; where that CLI points is its own configuration and is not checked here |
| `cloud` | as hybrid | through Hanzo Cloud, per grant | KMS |

## Connections

- `connect` starts the cloud's device flow and returns `verifyUrl` and `userCode` for the
  person. The flow handle stays local, and `poll` completes it.
- `use` runs `POST /v1/provider/{provider}/run` with the token the cloud holds.
- An expired connection (by its `expiresAt`) is refreshed before the call. If the cloud refuses
  a call as expired, the credential is refreshed and the call is **not** repeated: it may have
  acted before failing. The agent gets `EXPIRED_REFRESHED` and calls again.
- `disconnect` marks the connection revoked, removes every agent's `connector:<provider>`
  grant, then `DELETE /v1/provider/connection/{id}`.

The router enforces broker mode, per-agent `connector:<provider>` grants, and local revocations
on catalog `provider` and `connectors` actions, and refuses `provider get_connection_by_id_token`
in any spelling (`WITHHELD`): that endpoint answers a raw access token, which no agent is given.

## Proposed amendment to HIP-1335 (with hanzoai/hips#45)

HIP-1335's manifest covers a listing whose artifact is one blob reviewed in the cloud. A local,
offline install needs three more things. Proposed, not yet accepted:

1. **`artifact.files`** for a package directory: `{ "<path>": "sha256:<hex>" }` for every file.
   `artifact.hash` is the HIP-1471 digest of `artifact.files`, and `artifact.size` their total
   bytes, so "the bytes match the hash" keeps its meaning.
2. **`mcp`** for a `plugin` of the MCP-server form: `command`, `args`, `requires` (a program, or
   a `listingRef`), non-secret `env`, `secrets` (HIP-1471 §2.11 shape, the `app` being the
   listing), and `tools: [{ name, description, permissions }]`, each tool's permissions a subset
   of the listing's.
3. **A detached signature** (`hanzo-listing.sig`: `{ keyId, alg: "ed25519", sig }` over the
   manifest's HIP-1471 canonical form) by a publisher key, so provenance verifies with no
   network. In the cloud the publisher is the IAM org that owns the listing; offline, it is the
   key a person trusted.

## Not done here, said plainly

- **Consent binds an agent that cannot run arbitrary code as the person, and not yet one that
  can.** The broker's files belong to the person's OS user. The fs tool refuses writes to the
  broker's state, trust and tools, resolving `..` and symlinks as the kernel does. The exec
  classifier refuses `broker approve|deny|trust|untrust|mode|revoke|uninstall|disconnect`, in
  any case, whether the binary is on PATH, run by path or wrapped in `sh -c`.

  The exec classifier also blocks `broker approve|deny|trust|untrust|mode|revoke|uninstall|disconnect`
  regardless of binary name (including renamed copies, symlinks, and `cargo run -- broker ...`)
  and denies tampering with `HANZO_AGENT_EXEC`. In addition, `exec` injects `HANZO_AGENT_EXEC=1`
  with null stdin into every child process, and mutating `hanzo-mcp broker` CLI commands refuse to
  run when `HANZO_AGENT_EXEC` is set or when stdin is not an interactive TTY. Direct filesystem
  writes from arbitrary scripts outside `fs` still require a separate OS user, Visor microVM
  (hanzo-inc/universe#224), or Desktop-held consent tokens.
- **The audit chain has no key.** It finds an edited, reordered or dropped receipt, and receipts
  cut off the end (through `audit.head`). Anyone who can write the broker's directory as the
  person's OS user can rewrite the file and its head consistently.
- **No per-host egress.** A listing may ask `network:<host>`; its tools that need it are
  disabled. Holding a process to one host is HIP-0143's egress boundary. `spend` and
  `connector:<provider>` are disabled for local plugins likewise: nothing from the market
  receives the installer's balance or connection.
- **System directories stay readable** to a sandboxed tool (`/usr`, `/etc`, `/var`), but not
  writable; a program needs to read them. The microVM is what removes the rest.
- **Scrubbing** replaces granted secret values (4 characters or more) and credential shapes in
  string values. It does not rewrite object keys or encoded forms (base64 of a secret).
- **Two connection paths exist.** The existing `connectors` tool reads KMS-sealed tokens and
  calls vendor APIs directly. This broker never handles a token. Which one stays is a decision,
  not made here.
- **Platforms.** Proved on Linux. macOS is built, not run. Windows refuses local tools.
- **TypeScript.** The `@hanzo/mcp` TypeScript runtime does not carry the broker.

## Rollout and rollback

New behaviour only, apart from these changes to existing tools:
- the router refuses one raw-token operation;
- the fs tool refuses writes under `~/.hanzo/broker`, `~/.hanzo/trust` and `~/.hanzo/tools`;
- the classifier refuses the person's broker commands to agents, and applies the `hanzo-mcp`
  rules to a copy run by path (running a workspace-built `./target/debug/hanzo-mcp` is now
  "ask", the same as the bare name).

To roll back, revert the PR. State under `~/.hanzo/{broker,tools,trust}` is inert without it.
