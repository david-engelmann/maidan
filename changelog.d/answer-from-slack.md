### Answer an agent's question from Slack

- **Added:** a person links their Slack account (Tools, Preferences, or
  `PUT /members/{id}/slack-account`), and its holder confirms with a button.
  From then on an agent's question reaches them as a direct message with a
  button for each option, and a press is recorded as their answer.
- **Added:** `POST /workspaces/{id}/connections/slack/interactive` and
  `POST /integrations/slack/interactive`, the Interactivity request URL of the
  Slack app. Anyone whose account is not linked is pointed to Maidan. Questions
  that would send something out, and approval gates, are answered there only.
