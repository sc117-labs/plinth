# Browser extension access (one exact origin)

Plinth can allow browser requests that carry one selected extension Origin to use the local inference endpoints `GET /v1/models` and `POST /v1/chat/completions` on this PC's loopback. The setting is off unless you save one exact origin.

This setting only controls requests that carry the selected extension Origin; it does not isolate Plinth from other local clients and does not replace Host, inference-key, management-route, LAN or loopback behavior.

## Scope

- One exact origin, no wildcard and no list:
  - Chrome / Edge: `chrome-extension://` followed by 32 characters a-p; find the ID on `chrome://extensions` or `edge://extensions`.
  - Firefox: `moz-extension://` followed by a lowercase UUID, for example `moz-extension://xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`; copy the address from the extension page or `about:debugging`.
- The local inference endpoints above, reached on this PC's loopback.
- Existing authentication, Host, management-route and LAN behavior stay unchanged.
- The Browser extension card shows the current local inference API address and a copy button.

## Desktop: configure or replace (live)

1. Do **not** turn on *Let other devices on the local network use the models on this PC* for this.
2. Open **Settings → Network → Browser extension** (the last card in Network). The info button opens the short format, scope and key card; the extension origin label names where to find the extension ID.
3. Paste the exact origin into **Extension origin (exact)** and choose **Save**. Saving an empty field shows an error and does not revoke anything; use **Revoke** to clear a saved origin. The running gateway applies a saved origin on the next request; no restart is needed.
4. Enter a 16–128 character printable ASCII key without spaces into **Inference access key (write-only)** and choose **Save key** if no saved key exists yet. The field is write-only: it uses the existing settings and credential store, is not echoed back and is not shown in `settings.json` on a normal Windows profile. Saving a new key replaces the old one.
5. Point the extension at the API address shown on the card (default `http://127.0.0.1:17870/v1`) with the key in the `Authorization` header.

## Desktop: revoke (live)

Use **Revoke** in **Settings → Network → Browser extension**. The button is disabled when no origin is saved; clearing the field and choosing Save does not revoke. The saved key stays for later use and is never displayed. To replace the key, save a new one in the same card. `/admin` does not configure this setting.

## CLI: configure and revoke (restart required)

A `plinth run`, `plinth serve`, `plinth gateway` or `plinth models` process reads the shared settings file when it starts. It has no live settings reload, so after changing the extension origin you must **restart that CLI gateway process**; stopping it also ends extension access for that process.

1. Close the CLI gateway process that should change. Do not pass `--access-key`, `--generate-key` or a LAN listen address for extension-only use: those flags turn on remote mode for that run. Keep the default loopback listen address.
2. Edit `%APPDATA%\Plinth\settings.json` (or the explicit `--settings <file>` path) and set only these fields; leave `remote.enabled` and `lan.enabled` off:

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

   `remote.access_key` is the existing inference-key field. On the normal Windows profile the app moves a plain key into Windows Credential Manager on load and removes it from the file; tests or `--settings` temporary profiles keep the explicit file only. Do not share or commit that file.
3. Start the CLI command again on loopback. Only the selected extension receives the saved inference key; ordinary local requests stay no-key and `/admin` / management behavior stays as configured.
4. **Revoke:** stop the CLI process, remove `api.extension_origin` (or set it to `null`) in the same settings file, and start the CLI command again. The old process keeps the origin it loaded until restarted; desktop changes are live and do not need this restart.
