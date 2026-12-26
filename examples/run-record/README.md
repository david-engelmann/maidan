# Run records

[`run_record.py`](run_record.py) keeps what an agent did between taking a task
and handing it over, so somebody can read afterwards why a run went as it did.
It removes secrets, cuts the text to 1 MiB and sends it to Maidan, where anyone
who can read the task can open it (its transcript, under "Result and evidence"
in the console).

The [seat runner](../seat-runner/) and the [OpenRouter claimant](../openrouter/)
do this themselves. For any other harness, pipe what it printed into the script
once it has ended:

```sh
my-agent --json | tee run.jsonl
python3 examples/run-record/run_record.py \
  --workspace "$WS" --thread "$THREAD" --lease "$LEASE" --checkout . < run.jsonl
```

`MAIDAN_URL` and `MAIDAN_TOKEN` come from the environment. `--print` shows what
would be sent and sends nothing. Python 3.11 or newer, standard library only.

## Turn it on

A workspace keeps no run records until an administrator says so. Until then the
script sends nothing.

```sh
curl -X PUT "$MAIDAN_URL/workspaces/$WS/run-records" \
  -H "Authorization: Bearer $ADMIN_TOKEN" -H 'Content-Type: application/json' \
  -d '{"enabled": true}'
```

## What it removes, and what it cannot

Before anything leaves the machine it removes:

- **Every secret it can know:** the values of variables named like a secret in
  its environment and in the checkout's `.env` files, also when they are quoted,
  URL-encoded or in base64.
- **Everything shaped like one:** private keys, tokens of the common services,
  passwords in URLs, `Authorization` headers, and `NAME=value` where the name
  says it is a secret.

It cannot know a secret that looks like an ordinary word and comes from
somewhere else, one the agent spelled out in pieces, or personal data in a file
the agent read. Turn run records on where the people who can read a task may
also read what its agent saw.

A long transcript keeps its start and its end, and says how much was cut.

## Test

```sh
python3 -m unittest discover -s examples/run-record
```
