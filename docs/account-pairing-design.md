# Follow-up design: optional account sign-in for pairing

Status: design only, 2026-12-31. Not part of the QR, backup and connection fixes.

## Goal

Pairing a phone with a library computer should survive restarts, app updates,
address and port changes, network switches and offline periods, without the
person scanning a code again. An account is one optional way to carry the
pairing. Scanning a QR code, pasting a pairing link, or typing a short code
stays available for everyone, and no account is ever required (R7).

## Principles

- Optional and per person. Each person chooses whether to sign in. Devices that
  never sign in pair with a QR code, link or code exactly as today.
- No Albumen server holds anyone's photos or pairing secrets. The account only
  stores a small pairing record in storage the person already owns.
- The photo library stays read-only to viewers (R2). The pairing record holds
  addresses and a pairing secret, never photos or previews.
- Nothing nags. Sign-in is offered once in Devices & Roles as "Keep devices
  paired with your account (optional)".

## Pairing record

One record per library computer, written by that computer and read by the
person's other devices:

- library computer id (the existing host device id) and display name
- device token for this person's devices, or a per-device token issued on first use
- addresses: LAN IPv4 and IPv6, Bonjour service name, Tailscale IPv4 and name, port
- a record version and updated time, so a newer record replaces an older one
- the certificate or public key fingerprint the phone already pins, when used

The record is encrypted before it is stored, with a key that only the person's
devices hold.

## Apple devices

- CloudKit private database of the person's iCloud account is the preferred
  store: it syncs across the person's Apple devices and is end-to-end private
  to that account.
- iCloud Keychain is the fallback for the pairing secret when CloudKit is not
  available; addresses can then still come from Bonjour and Tailscale.
- The Mac app and the iPhone app use the same container. Signing in is a normal
  system prompt, shown only after the person turns the option on.

## Later platforms

Google sign-in for Android, Windows and Linux, storing the same encrypted
record in the person's own Google Drive app data folder. A person can use one
provider per device; the record format is the same.

## Keeping the connection working

- Restart or update: the pairing record and the device token are stored on
  disk, so both sides reconnect without pairing again.
- Address or port change: the computer updates its record when its addresses
  change. The phone tries the saved address, then Bonjour on the local network,
  then the addresses in the record, then Tailscale. A candidate is used only
  when it answers as the paired computer with the saved id.
- Network switch (Wi-Fi, cellular, VPN): the phone retries immediately when the
  network path changes, using the same order.
- Offline: browsing continues from saved previews. The sheet says it can't
  reach the computer and keeps retrying. Edits and backups wait and resume.
- Pairing revoked on the computer: the phone says the pairing was removed and
  offers "Pair again". The record is updated so other devices see it too.
- Conflicts: the record with the highest version wins; ties use the latest
  updated time.

## No-account fallback

QR code, pairing link and short code stay the default. They use a short
one-time code and only the addresses a phone is likely to reach, so the QR code
stays sparse enough to scan off a screen.

## Checks before shipping

- Pair once, then restart both apps, update both apps, change the Mac's port,
  switch the phone between Wi-Fi and cellular, and take the Mac offline and
  back: the phone reconnects each time without pairing again.
- With sign-in off, every pairing path works as before.
- The record contains no photo data, and the library folder is never written.
