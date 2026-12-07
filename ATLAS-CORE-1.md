# ATLAS-CORE-1 — atlas-ref/v1

RecallEngine resolves a reference against the published tip. The command and the route only read.

```text
recall ref resolve --db history.sqlite --message-id msg-a --ic 1 --conversation-id conv-a --virtual-project atlas-desk
```

`GET /v1/atlas-ref` returns the same document. `/v1/meta`, `/v1/messages`, and `/v1/references` keep their existing shape.

| Ask | Result |
|---|---|
| Message id and IC name the same active message, and the conversation matches | `exact`, with `graph_path` |
| IC and message id name two different rows, or the conversation does not own the row | `mismatch`. Two different rows produce candidates and no chosen message |
| The identifiers agree and the message is inactive | `inactive`. The IC and the path remain |
| Nothing matches | `unresolved` |
| `revision` is not the published tip | `revision_mismatch`. No message is returned as if it belonged to that older number |
| No canonical publication | `no_revision` |

Native membership comes from the current `project_memberships` row: `known`, `unknown`, or `unattested`. A virtual project id is returned beside it and is never written. An official export that no longer contains a message does not by itself mark that message inactive.
