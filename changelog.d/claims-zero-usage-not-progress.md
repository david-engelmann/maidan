### A usage report of nothing no longer spares a failed claim its hold

- **Fixed:** a plain release after a usage report with no tokens, turns or cost is judged empty, so `claim_next` holds the thread back from that member for the full first step. A seat that failed before its model answered (an expired sign-in, a hook that never ran) filed such a report and was handed the same thread straight back, and two failing seats traded the same threads every minute. A report that shows any work still spares the first release in a row.
