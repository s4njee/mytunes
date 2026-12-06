# 0043. QR-only sync pairing

Accepted by the owner on 2026-12-05.

MyTunes pairs a phone using only the desktop’s QR code. The proposed six-word
flow is withdrawn. There is no manual address entry. This supersedes the
fallback proposal in ADR-0033 and ADR-0035.

The QR contains the desktop’s LAN endpoints, certificate fingerprint and a
five-minute, single-use token. The phone presents its own TLS certificate and
pins the desktop certificate before submitting that token. In release and
profile builds the phone only accepts camera scans. Debug builds can inject
the complete QR payload for camera-less emulators using the same credentials
and checks. They do not issue or accept another kind of code.

The desktop continues to advertise its bound LAN addresses via mDNS. A phone
does not need Bonjour or NSD discovery to pair.
