# Real-device logs from the product owner (desensitized, 2026-11-26 to 11-29)

`real-logs-2026-11.tar.xz` (about 2.4 MB): every log, session record (`.pdsr`), Android gesture trace and phone diagnostic bundle the product owner sent in the 11-26 to 11-29 sessions, 44 uploads, 127 files in total.

- **Desensitized** with `scripts/anonymize-log.py --pairs`: every file shares one set of placeholders.
  - What gets replaced: IPv4 → `ip-N`, IPv6 → `ip6-N`, hex strings of 16+ characters → `id-N`, device codes → `000 000 00N`, user directories → `user`.
  - A given IP or device code maps to the same placeholder on both sides, so logs from the two ends can still be compared.
  - Timestamps, bitrates, latencies, frame sizes, QP and all other numbers are left unchanged.
  - `.pdsr` session records contain no addresses or device identifiers (only version, estimator name and numbers), so they are included as-is.
- **Original files** (with IPs) are not in the repository (it is public). The product owner has a copy; ask them for it if you need it.
- **Directory names** are the upload id plus the original file name. The main batches:
  - 11-28 phone ↔ Mac (Wi-Fi, 4G), plus UU and ToDesk comparison tests: the `peerdesk.log` and `peerdesk-diag-*` directories.
  - 11-29 Mac (Intel, at home) controlling Windows (Intel Quick Sync, at the office):
    - `peerdesk.log` / `peerdesk-2.log` are the Mac controller side;
    - `peerdesk-win` is the Windows host;
    - `records-mac` / `records-win` are the session records from both ends.
  - 11-29 A/B on the same Windows machine:
    - `peerdesk-soft` + `records-soft`: OpenH264. Only the third session, 01:47:25, is really OpenH264; the first two were still QSV.
    - `peerdesk-hw` + `records-hw`: Intel Quick Sync.
- **Analysis** using this data: `docs/research/H-hw-encoder-quality.md` (on the hw-quality branch), `bench-competitors-2026-11-28.md`, and `HANDOFF.md` §0.

Extract: `tar -xJf real-logs-2026-11.tar.xz -C <empty directory>` (treat it as data; don't run anything inside it).
