# Karma

A Soulseek client built as a daemon (`karmad`) with a proper API, a streamlined
web UI, and later a native desktop client. Everything talks to the daemon over
the same public API.

## Layout

```
crates/
  karma-proto   Soulseek wire protocol: framing, message encode/decode. No I/O.
  karma-core    Async networking on tokio: server connection, session, peer
                connections (direct and firewalled), listener, and the client
                (one connection per peer, searches, resumable downloads).
  karma-config  The TOML config file.
  karma-portmap Asking the router to forward a port: UPnP IGD, NAT-PMP.
  karma-shares  Share index: scanning shared folders, audio attributes (lofty).
  karma-store   Persistent state in SQLite: download queue, audio metadata cache.
  karma-api     Types of the daemon's HTTP/WebSocket API, shared with clients.
  karmad        The daemon: stays logged in, keeps the queue, serves the API.
  karma-testkit Test fixtures (a scriptable fake Soulseek server).
web/            The web UI: Svelte 5 + Tailwind, embedded in karmad.
```

Planned:

```
  karma-client      typed async Rust client for the API (used by the native client and CLI)
```

The native client builds on `karma-client`, so it never speaks Soulseek
itself and can run on a different machine than the daemon.

## Install on Arch

`packaging/arch` holds the recipe for `karma-git`: `makepkg -si` there
builds and installs it. It installs `karmad` with the web UI built in and
a systemd user unit:

```sh
mkdir -p ~/.config/karma
install -m600 /usr/share/doc/karma-git/config.example.toml ~/.config/karma/config.toml
$EDITOR ~/.config/karma/config.toml
systemctl --user enable --now karmad
karmad token --url    # opens the web UI logged in
```

## Try it

```sh
cargo test --workspace

# Log in and watch what the server sends.
cargo run -p karma-core --example login -- --seconds 30

# Connect to a user, show their info and browse their shares.
cargo run -p karma-core --example peer -- --user SOMEONE

# Search and print results as they arrive.
cargo run -p karma-core --example search -- "artist album" --seconds 20

# Queue downloads and run the queue; it survives restarts and partial files
# resume. Without arguments it continues the saved queue; --list shows it.
cargo run -p karma-core --example download -- --user SOMEONE --path 'Music\Album\01.flac'
cargo run -p karma-core --example download
cargo run -p karma-core --example download -- --list
```

The queue lives in `~/.local/state/karma/karma.db` (`$XDG_STATE_HOME`). Downloads from users who are
offline wait (without taking a download slot) and continue when the server
reports them back online. Users who are online but unreachable are retried
with growing pauses (1, 2, 4, 8, then every 15 minutes; 10 attempts).

karmad gets a file from someone else if its source fails, is offline or
unreachable for 5 minutes, or keeps us in a queue that doesn't move for 30.
Only the very same file will do: of the exact same size, and either by the
same name or in a folder whose audio files all have the same sizes. Other
sources come from search results. `[downloads] switch_sources = false` turns
it off.

## The daemon

```sh
cargo run -p karmad            # connects, reconnects, resumes the queue
cargo run -p karmad -- token   # prints the API token
```

The API lives under `http://127.0.0.1:5030/api/v1` (`[api] listen` in the
config). Every route needs the token, as `Authorization: Bearer <token>`, or
`?token=` for the WebSocket; the `OpenAPI` description at `/api/v1/openapi.json`
is public.

| Route | |
|---|---|
| `GET /status` | account, connection state, listen port, whether searches reach us, whether the router lets peers in |
| `POST /connect` | reconnect now (e.g. after the account was used elsewhere) |
| `GET/POST /searches`, `GET/DELETE /searches/{id}` | searches and their results |
| `GET/POST /downloads`, `DELETE /downloads/{id}` | the download queue |
| `DELETE /downloads?state=finished` | forget finished (or `completed`, `failed`, `cancelled`) downloads |
| `GET /downloads/{id}/sources`, `POST /downloads/switch` | who else has the very same file; get it from them |
| `POST /downloads/{id}/retry` | start a failed or cancelled download again |
| `GET /users/{name}/info`, `/picture`, `/shares` | ask a user about themselves, browse their files |
| `GET/PUT /settings` | folders, limits, port, profile text and more; saved to the config file |
| `GET /directories?path=` | subfolders on the daemon's machine, for picking folders remotely |
| `GET /shares`, `POST /shares/rescan` | what's shared, scan progress, rescan after adding files |
| `GET /uploads`, `DELETE /uploads/{id}`, `DELETE /uploads` | files others download from us; cancel, clear finished |
| `GET /users`, `PUT /users/{name}` | buddies, blocked users, upload priority, notes |
| `GET/PUT/DELETE /profile/picture` | our picture; the text is a setting |
| `GET /rooms`, `/rooms/public`, `GET/PUT/POST/DELETE /rooms/joined/{name}`, `POST …/read` | chat rooms |
| `GET /conversations`, `GET/POST/DELETE /conversations/{name}`, `POST …/read` | private messages |
| `GET/POST /wishes`, `GET/DELETE /wishes/{id}`, `POST /wishes/{id}/seen` | the wishlist: searches repeated in the background |
| `GET /events` | WebSocket of JSON events: status, downloads, search results, messages, wishes |

```sh
TOKEN=$(karmad token)
curl -H "Authorization: Bearer $TOKEN" -d '{"query":"artist album"}' \
     -H 'content-type: application/json' http://127.0.0.1:5030/api/v1/searches
```

`contrib/karmad.service` runs it as a systemd user service.

## Web UI

karmad serves the UI at `http://127.0.0.1:5030`. `karmad token --url` prints
a link that logs the browser in; the token stays in the browser's local
storage.

Search results that several users offer as the exact same audio files show
once, with a choice of source. Keys: `/` search, `j`/`k` move through results,
`Enter` show files, `d` download.

```sh
cd web && npm install && npm run build   # before building karmad for release
cargo build --release -p karmad          # embeds web/dist
```

Debug builds read `web/dist` from disk, so a rebuilt UI shows up on reload.
For hot reloading, run karmad and `npm run dev` in `web/` (it forwards the
API). After changing the API, `npm run gen:api` regenerates the TypeScript
types from karmad's `OpenAPI` description, and `npm run check` type-checks.

## Configuration

`~/.config/karma/config.toml` (or `$XDG_CONFIG_HOME/karma/config.toml`); the
documented format is in
[`crates/karma-config/config.example.toml`](crates/karma-config/config.example.toml).
Unknown keys are errors. The password can come from `password_command`
(e.g. `pass show soulseek`) instead of the file.

Soulseek creates an account on first login and has no password reset, so the
config (or your password manager) is the only copy. Server rules forbid
scripts that generate usernames; use one fixed account.

## Protocol notes

- Reference: Nicotine+ `doc/SLSKPROTOCOL.md`.
- We log in as major version `177`, which is reserved for experimental clients.
  Request a dedicated version from the Soulseek admins before a public release.
- soulseek-rs (MIT) is a second reference for behaviour the spec leaves
  implicit, and a local interop partner: Karma browses a soulseek-rs instance
  over both the direct and the firewalled path.
- Don't invent protocol extensions. Interoperability with Nicotine+, SoulseekQt
  and slskd comes first.

## Roadmap

1. ~~Server framing, login~~
2. ~~Peer connections: direct, indirect (`ConnectToPeer`/`PierceFirewall`), listener~~
3. ~~Searching and streaming search results~~
4. ~~Downloads: queueing, transfer negotiation, resume, persistent queue,
   limits~~
5. ~~`karmad` with REST + WebSocket events + OpenAPI, web UI (Search, Transfers, Browse)~~
6. Sharing: ~~index and browsing, uploads, answering searches (distributed
   network, as a leaf), UPnP/NAT-PMP~~
7. ~~Private messages, wishlist, chat rooms, buddies~~
8. Native client on `karma-client`

## License

GPL-3.0-or-later; see [LICENSE](LICENSE).
