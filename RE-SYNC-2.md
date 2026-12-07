# RE-SYNC-2

The first real `recallengine-sync/v1` flow. RecallEngine publishes the revision. A companion may inspect, apply, and then read the tip. It does not mint the version number.

No personal export is used. The qualification corpus is bound to generation 3 before its first official import, so the labels below are `V3.0`, `V3.1`, `V3.2`, and `V4.0`. An unbound database still publishes its first official import as `V1.0`.

```text
recall sync bind    --db history.sqlite --corpus corpus-demo --generation 3 --account acct-a
recall sync inspect --file batch.json --db history.sqlite
recall sync apply   --file batch.json --db history.sqlite
```

`sync bind` records the single corpus and the generation used by the first official publication. It does not publish a revision. A second corpus in the same database is refused.

Inspect opens the database read-only after migrations and does not insert a batch, an IC, or a revision. Apply is explicit. Account and corpus checks happen before the transaction. A parent that is neither in the database nor in the batch rolls the transaction back: the tip stays, and the IC that the attempt would have used is not consumed.

| Scenario | Published tip |
| --- | --- |
| Official initial export | `V3.0` |
| Inspect the batch | `V3.0` |
| Apply a new message on a known conversation | `V3.1` |
| Replay that batch | `V3.1` |
| Transactional failure (`unresolved_parent`) | `V3.1` |
| Apply a new conversation | `V3.2` |
| Same provider id, different text | `V3.2`, conflict variant, confirmed text kept |
| Attested project change | `V3.3`, previous membership closed |
| Project not observable | `V3.3`, known membership kept; a conversation with no attestation is `unknown` |
| Account fingerprint changed | `V3.3`, apply refused before any write |
| Later official export built before the latest sync | `V4.0` |

`V4.0` keeps the sync-only messages, their ICs, the current node chosen by the newer observation, the project history, and the conflict variant. Official text that is not strictly newer than the stored observation is kept and the older payload is stored as a variant. Absence from a delta, or from that later export, does not deactivate a message.

A conflict by itself, a replay, an inspection, and an unobservable project on an already attested conversation do not publish a content revision. Same-digest messages are evidence. New messages receive ICs inside the apply transaction, after the existing maximum, and a known message keeps its IC.

Limits: this lot does not speak to Atlas, a Chrome extension, or a local bridge. Attachments, explicit deletion, and more than one corpus per database are out of scope. The batch refuses authentication field names and non-text parts. Ambiguous message dates are quarantined instead of inserted.
