# Barry Harness 1.0.0 — Remote access changes

## Connecting after the update

1. Open **Settings > Remote** on the desktop. Set a user name and password, choose who can connect, then turn on remote access.
2. Use the displayed **HTTPS** address. Replace old HTTP bookmarks. For a phone, select **This network (own devices)** and choose an address reachable from that device. A loopback address only works on the computer running Barry.
3. Barry generates a local, self-signed certificate. Your browser may display a trust warning. Compare its SHA-256 certificate fingerprint with the desktop before entering a password or pairing. Stop if the fingerprints differ or cannot be verified.
4. Sign in or scan a one-time pairing code. The sign-in page QR code opens a sign-in page and does not grant access by itself.

Barry keeps the HTTPS identity in its settings folder. Protect the private file `remote-https.json`. Barry does not install a system trust root. If your network addresses change, turn remote access off and on to refresh them. A different address list generates a new certificate. Verify its fingerprint again.

## Sign-in and pairing

- A regular sign-in uses a browser session cookie and expires on the server after 12 hours. **Stay signed in on this device** allows up to 30 days. Previous long-lived sessions may require a new sign-in.
- Pairing uses a session cookie. Only the newest code works. It expires after five minutes or one use. The panel counts down and removes used codes on refresh.
- **Sign out of this browser** clears one session. Turning off remote access, changing credentials or choosing **Sign out every browser** revokes all sessions. Barry reports failures to save session changes. If this happens, fix the settings folder permissions and repeat sign-out before restarting.
- Revocation stops further response delivery. Work already running on the desktop may continue.

## Connection recovery

- Barry reports invalid or incomplete responses. Check the conversation before resending a message to avoid duplicate work.
- Command requests time out after two minutes. Prompt streams time out after five minutes without data. Slow connections have a bounded response queue.
- Live updates reconnect after interruptions and refresh sessions, settings, models, extensions and active tasks. Transient terminal output during a disconnect is not replayed.
- Status polling preserves edits and stops when the panel closes.
