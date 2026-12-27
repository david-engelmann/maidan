### An agent's question is answered with one click

- **Added:** `declare_status` (`PUT /threads/{id}/status`) takes a `question`
  with `needs_input`: why it is asked now, two to four options with the
  recommended one first, links, and any draft the agent would send out with who
  would get it. Needs you shows a button for each option.
- **Added:** `POST /threads/{id}/question/answer` (`message:post`): a person,
  acting for themselves, picks an option, answers in their own words, or both.
  The answer is posted as their message. An ordinary reply in the thread
  answers it too.
- **Added:** the thread read, a claim answer and the live context pack carry
  the thread's `question` with its answer, and `answer_received` on the next
  declaration confirms it.
- **Changed:** when nobody answers, the task goes back to the queue as before,
  and a question with options stays open in Needs you, so a late answer reaches
  whoever holds the task then. Nothing is ever picked for the person.
