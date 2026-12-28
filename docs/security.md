# Security Configuration

## Default security settings

By default the API listens on `127.0.0.1` and accepts cross-origin browser requests from loopback origins on its own port. Responses carry Content-Security-Policy, `X-Content-Type-Options: nosniff` and `X-Frame-Options: DENY`.

CORS governs which web pages may read API responses. Local processes can connect directly.

## Runtime configuration

The headless server (`localpaste`) and the API embedded in the GUI read the same environment variables, except where noted.

### Environment variables

| Variable | Default | Description |
| --- | --- | --- |
| `DB_PATH` | [Platform data directory](storage.md#choosing-a-database) | Directory holding the [database and support files](storage.md#backend-and-file-layout) |
| `PORT` | `38411` | Listener port used when `BIND` is unset |
| `BIND` | unset | Listen address as `IP:port`, such as `127.0.0.1:3055` or `[::1]:3055`. Overrides `PORT` and accepts IP literals only |
| `ALLOW_PUBLIC_ACCESS` | disabled | [Permit non-loopback listeners and cross-origin requests](#when-allow_public_access-is-needed) |
| `MAX_PASTE_SIZE` | `10485760` | Maximum paste size in bytes, for API and GUI writes |
| `AUTO_SAVE_INTERVAL` | `2000` | GUI autosave delay in milliseconds |
| `AUTO_BACKUP` | disabled | [Create a startup backup](deployment.md#backups) (headless server) |
| `LOCALPASTE_BACKUP_DIR` | `DB_PATH` | Base directory for [GUI, manual and startup backups](deployment.md#backups) |
| `LOCALPASTE_BACKUP_RETENTION_LIMIT` | unlimited | Positive number of managed snapshots to keep per store |
| `LOCALPASTE_SEARCH_CASE_SENSITIVE` | disabled | Case-sensitive matching for search requests that omit `case_sensitive` |
| `LOCALPASTE_VERSION_INTERVAL_SECS` | `300` | Minimum seconds between saved history snapshots of a paste (`>= 1`) |
| `LOCALPASTE_VERSION_RETENTION_LIMIT` | `200` | Maximum history snapshots kept per paste (`1..=1000`) |
| `LOCALPASTE_PASTE_VERSION_INTERVAL_SECS` | unset | Legacy fallback for `LOCALPASTE_VERSION_INTERVAL_SECS` |
| `MAGIKA_FORCE_CPU` | `true` | With Magika enabled, run ONNX Runtime on the CPU. Set to `false` to use the runtime's provider defaults |
| `RUST_LOG` | server `localpaste=info,tower_http=warn`, GUI `localpaste=warn,localpaste_gui=info` | Tracing filter |
| `LP_SERVER` | unset | Explicit [`lpaste` API endpoint](cli-gui-workflows.md#connect-to-the-running-gui) |

`localpaste` rejects malformed listener, numeric, history and boolean settings during startup. The GUI logs a warning and falls back to defaults for those values. A blank `DB_PATH` is a server startup error and selects the default store in the GUI. An ambiguous default path prevents either app from starting. The backup options are checked when the operation runs. Set variables in the process environment. See [`.env.example`](../.env.example) for examples.

`MAX_PASTE_SIZE` applies to decoded paste content. For HTTP requests, the limit is six times `MAX_PASTE_SIZE` plus 16 KiB, capped at 256 MiB. The larger limit accommodates JSON escaping. With `MAX_PASTE_SIZE` above about 42 MiB, heavily escaped content can reach the request cap first.

See [database ownership](storage.md#operational-expectations) when setting `DB_PATH`.

## Public exposure (not recommended)

Anyone who can reach the API can read, change, and delete every paste without credentials. For remote access, tunnel to the loopback listener with `ssh -L 38411:127.0.0.1:38411 user@host` or restrict access to a VPN. To publish the API, use a reverse proxy with TLS and authentication.

### Reverse proxy on the same host

Keep the default listener and forward requests from the proxy to `http://127.0.0.1:38411`.

```nginx
server {
    listen 443 ssl;
    http2 on;    # nginx 1.25.1 or later; older versions use "listen 443 ssl http2;"
    server_name paste.example.com;

    ssl_certificate     /path/to/cert.pem;
    ssl_certificate_key /path/to/key.pem;

    # The API has no authentication of its own.
    auth_basic           "LocalPaste";
    auth_basic_user_file /etc/nginx/localpaste.htpasswd;

    # nginx rejects request bodies over 1 MB by default. LocalPaste enforces
    # MAX_PASTE_SIZE itself, so allow at least its request limit (about 60 MiB
    # with the default MAX_PASTE_SIZE).
    client_max_body_size 64m;

    location / {
        proxy_pass http://127.0.0.1:38411;
    }
}
```

### When `ALLOW_PUBLIC_ACCESS` is needed

Set `ALLOW_PUBLIC_ACCESS=1` if the listener needs a non-loopback address, for example when a proxy runs on another host, or if web pages from other origins call the API directly. With public access disabled and a non-loopback `BIND`, the server exits. The GUI uses `127.0.0.1` with the requested port.

> [!WARNING]
> Public access allows CORS from any origin. Add authentication at the proxy.

With a non-loopback `BIND`, restrict the port at the firewall to the proxy host, for example `ufw allow from <proxy-ip> to any port 38411`.

## Threat model

LocalPaste is designed for one user in a trusted local environment.

- Escape paste content when rendering it as HTML. LocalPaste preserves the content as written.
- Local callers can overload the API. Apply rate limits at a reverse proxy if needed.
- The API accepts any `Host` header and is vulnerable to DNS rebinding through a hostname that resolves to loopback.
- The database is unencrypted. Use disk encryption to protect it.
- LocalPaste provides diagnostic tracing. Use a proxy for access logs.

## Reporting security issues

Report suspected vulnerabilities privately and allow time for a fix before disclosing them publicly. To ask how to send a private report, open a [GitHub issue](https://github.com/pszemraj/localpaste.rs/issues/new) with only that request.

## Local data

Paste content and metadata stay in the local database. LocalPaste has no built-in cloud sync, analytics, or tracking. Local storage does not prevent access through configured API clients or exports.
