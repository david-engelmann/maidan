### A starved database pool and a refused usage report reach the operator

- **Added:** with `MAIDAN_OPS_ALERT_CHANNEL` set, the server posts once when its database pool is starved (for three minutes in a row, five or more requests a minute waited over 2 seconds for a connection) and posts "Resolved" after the first minute with none. On 2026-12-07 one instance's pool made requests wait 2 to 4 seconds for 22 hours, and nothing posted.
- **Changed:** a usage report refused with 409 (`POST /threads/{id}/usage`) logs why at INFO, with the thread and reporter ids. Until now the reason was only in the response body.
