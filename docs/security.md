# Security Configuration

## Default security settings

By default the API listens on `127.0.0.1` and accepts cross-origin browser requests from loopback origins on its own port. Responses carry Content-Security-Policy, `X-Content-Type-Options: nosniff` and `X-Frame-Options: DENY`.

CORS governs which web pages may read API responses. Local processes can connect directly.

## Request size

[`MAX_PASTE_SIZE`](config_reference.env) applies to decoded paste content. For HTTP requests, the limit is six times `MAX_PASTE_SIZE` plus 16 KiB, capped at 256 MiB. The larger limit accommodates JSON escaping. With `MAX_PASTE_SIZE` above about 42 MiB, heavily escaped content can reach the request cap first.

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

Set [`ALLOW_PUBLIC_ACCESS=1`](config_reference.env) only when a proxy needs to reach a non-loopback listener or web pages from other origins must call the API directly. A reverse proxy on the same host can use the default listener.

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
