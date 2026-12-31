# Browser extension access (one exact origin)

Plinth can allow **one exact browser-extension origin** to use only the local
inference endpoints `GET /v1/models` and `POST /v1/chat/completions` on this PC.
It is denied by default. This does **not** turn on LAN access, and it never opens
management routes (`/plinth/v1/...`) or `/admin` to an extension.

## What is allowed

- One exact origin, no wildcard and no list:
  - Chrome / Edge: `chrome-extension://<32 characters from a-p>` (for example an extension id
    from `chrome://extensions` / `edge://extensions`).
  - Firefox: `moz-extension://<lowercase UUID>` (from the extension's own page).
- Requests from **this PC's loopback** only, with a local `Host` header.
- Only `GET /v1/models` and `POST /v1/chat/completions`, without a query string.
- CORS preflight is limited to `GET`/`POST` for those paths and to the headers
  `authorization`, `content-type`, `x-api-key`.
- Real requests need a separate, valid inference access key, sent as
  `Authorization: Bearer <key>` or `x-api-key: <key>`. The key is never taken from
  management credentials, an `/admin` session, loopback exemption, no-key LAN mode
  or the local-proof header.
- Once a request passes the Host / loopback / exact-Origin / route checks, safe
  `401`, `403` and `429` responses are readable by the extension with the exact
  origin, `Vary: Origin` and `Cache-Control: no-store`; they contain fixed error
  text and no key or internal diagnostic. Other origins, duplicate `Origin` headers
  and management paths get no CORS grant.

## Desktop: configure or replace (live)

1. Do **not** turn on *Let other devices on the local network use the models on this PC*.
2. Open **Settings → Network → Browser extension**; the circular info button opens
   the short scope and format card.
3. Paste the exact extension origin (for example `chrome-extension://…`) into
   **Extension origin (exact)** and choose **Save**. The running gateway applies it
   on the next request; no restart is needed.
4. Enter a 16–128 character printable ASCII key without spaces into **Inference
   access key (write-only)** and choose **Save key**, if no saved access key
   exists yet. The field is write-only: it is stored through the existing settings
   and credential store, is not echoed back and is not shown in `settings.json` on
   a normal Windows profile. Saving a new key replaces the old one at once.
5. Point the extension at `http://127.0.0.1:<port>/v1` (default port 17870,
   `GET /v1/models`, `POST /v1/chat/completions`) with the key in the `Authorization`
   header. Management routes and `/admin` intentionally stay unavailable to it.

## Desktop: revoke (live)

In **Settings → Network → Browser extension**, clear **Extension origin (exact)** and save,
or choose **Revoke**. The old origin is refused with `403` from the very next
request; no restart is needed. The saved access key stays for later use and is
never displayed. To replace the key, save a new one in the same card.

The desktop Settings screen is the only configuration entry for this feature;
`/admin` does not expose or change it.

## CLI: configure and revoke (restart required)

A `plinth run`, `plinth serve`, `plinth gateway` or `plinth models` process reads
the shared settings file when it starts. It has no live settings reload, so after
changing the extension origin you must **restart that CLI gateway process**;
stopping it also ends extension access for that process.

1. Close the CLI gateway process that should change. Do not pass `--access-key`,
   `--generate-key` or a LAN listen address for extension-only use: those flags
   turn on remote mode for that run. Keep the default loopback listen address.
2. Edit `%APPDATA%\Plinth\settings.json` (or the explicit `--settings <file>` path)
   and set only these fields; leave `remote.enabled` and `lan.enabled` off:

   ```json
   {
     "api": {
       "extension_origin": "chrome-extension://<32 a-p characters>"
     },
     "remote": {
       "access_key": "<16-128 printable characters, no spaces>"
     }
   }
   ```

   `remote.access_key` is the existing inference-key field. On the normal Windows
   profile the app moves a plain key into Windows Credential Manager on load and
   removes it from the file; tests or `--settings` temporary profiles keep the
   explicit file only. Do not share or commit that file.
3. Start the CLI command again on loopback. Only the selected extension receives
   the saved inference key; ordinary local requests stay no-key and `/admin` /
   management behavior stays exactly as before (old remote keys and the loopback
   exemption are ignored while LAN is off).
4. **Revoke:** stop the CLI process, remove `api.extension_origin` (or set it to
   `null`) in the same settings file, and start the CLI command again. The old
   process would keep the old origin until it is restarted; a fresh process denies
   the old origin immediately on its first request. Desktop changes are live and
   do not need this restart.

## Development / test recipe (synthetic only)

Tests use temporary settings files and in-memory or ephemeral loopback listeners:
never point tests at the real `%APPDATA%` profile, credentials or port 17870.
The stored field is `api.extension_origin`; see `crates/plinth-engines/tests/extension_origin.rs`
and `crates/plinth-cli/src/remote.rs` tests for the exact rules and cases.
