### A review's critical finding no longer holds the review itself

- **Fixed:** A critical finding in the result of a thread whose task kind is `review` (a seat's pre-review of a pull request, or a change's second-family review child) no longer writes a `request_changes` on that thread or makes its close need an approval. The finding is about the change under review. Holding the review thread kept it in `in_review`, sent the change request to the reviewer, and made a same-head resend look like a duplicate of a live thread.
