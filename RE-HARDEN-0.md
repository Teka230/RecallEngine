# RE-HARDEN-0

Qualification of the official ChatGPT import before any sync delta. No personal export is used. RecallEngine still does not apply `recallengine-sync/v1`.

An official commit publishes one row in `canonical_revisions`: monotonic `revision`, `generation` incremented, `minor` 0, coverage `official_export`. The read API exposes that publication from `GET /v1/meta`. `snapshot_id` stays `import-run:{id}` and names the run that published it.

A run that is still `running`, a failed run, and a sidecar-only pass do not publish a revision. The same conversation shards imported again do not either. `V x.1` remains reserved for a future acknowledged sync batch.

| Gate | Result |
| --- | --- |
| Unsafe asset key rolls the canonical write back and leaves the previous publication in place | `tests/re_harden.rs` `catalog_rejection_rolls_back_and_keeps_the_publication` |
| A conversation moved between shards keeps its message id and IC | `redistributed_fragments_keep_ic_and_absence_is_not_deletion` |
| A conversation missing from a later export stays active | same test, issue `ABSENT_NOT_DELETED` |
| Feedback added while the shards are unchanged is stored and does not publish a revision | `sidecar_only_change_imports_without_a_new_revision` |
| A `running` run and a failed re-parse do not change the published tip | `failed_import_and_a_running_run_do_not_move_the_published_tip` |
| Two reads of `/v1/meta` observe the same publication | same test |

Limits: this lot does not resume an import that crashed inside the canonical transaction. The next import re-reads shards whose previous run did not finish as `completed`. There is still no sync parser, no corpus binding, and no account check. Absence is preserved; an explicit deletion mechanism is out of scope.
