---
"@rustrak/server": patch
---

Session replay scrubbing no longer misses a card number written next to another number, an IP address followed by a port, or an IPv6 address ending in `::`. It leaves alone the coordinates of drawings that happened to look like a card number. A new PostgreSQL database starts again.
