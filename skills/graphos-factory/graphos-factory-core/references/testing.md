# Testing

`graphos-factory-core evidence` checks customer context before invoking live
tests. Unresolved context is `not_run` with a reason;
an invalid record fails that layer. Offline layers continue. Run
`graphos-factory-core context check . --phase live --json` to see what is missing.
See [`customer-context.md`](customer-context.md).

Eight layers. Each exists because it catches something no other layer can, and
each has a blind spot that makes a green result mean less than it looks. The
table is the most valuable thing in this file: it tells you which green
checkmarks to distrust.

| Layer | Command | Catches | Blind to |
|---|---|---|---|
| compose | `scripts/compose.sh` | invalid SDL, unresolved selection fields, connect-spec violations | anything about runtime values |
| connector unit | `scripts/unit.sh` | outbound request shape, nested object and list `$args` included (supergraph plugin v2.15.4 or later; `unit.sh` checks it first) | a write whose unit entry nobody wrote (scaffold drafts none for an object argument), whether the API agrees |
| WireMock e2e | `scripts/e2e.sh` | the only layer where a real router parses real documents and sends real requests | whatever the fixture does not assert |
| write-body proof | in-process in `graphos-factory-core evidence`; standalone `graphos-factory-core serialization` | a body-sending write whose argument, fixed body value, omission or explicit null no executed e2e case demands at its own wire location; a write with no arguments; reports write gaps and read gaps apart (non-gating) | anything the e2e layer does not execute: it reads that layer's per-case log and is only as strong as it |
| conformance | `graphos-factory-core validate` | fixture and request bodies vs. the spec or the inferred schema | anything self-consistently wrong in a wrong spec |
| lint | `graphos-factory-core lint` | coverage, namespacing, the target's contract, opaque-JSON policy, a decision with no alternative (`decision-without-alternative`) | correctness of what is covered |
| json-accounting | `graphos-factory-core spans json-accounting --json --check` | a response field, root-field argument or input field the SDL still types as the workspace's JSON scalar with no resolved `json_reasons` entry, or one whose recorded reason no longer holds against `inventory.json` (non-gating) | whether the reason is the right call: it re-checks the predicate, not the judgement |
| live | `scripts/live.sh` | spec-vs-reality, silent nulls | runs only with a credential (or against a keyless sandbox); a case chains ids only from an earlier case in the same run |

compose, unit, e2e and live run rover's supergraph composition plugin, and
e2e and live run the Apollo Router; the composition plugin and the Router
are licensed under the Elastic License v2
(https://www.elastic.co/licensing/elastic-license). The user accepts it,
once, by reading it and setting `APOLLO_ELV2_LICENSE=accept` in their
environment; rover reads the variable itself. The scripts never set it:
until it is set, `toolchain.sh` downloads neither the plugin nor the Router,
e2e downloads no Router, and those four
wrappers print the instruction and exit 3, which `evidence` records as
`not_run` with the reason `<layer>: APOLLO_ELV2_LICENSE is not set to
accept, …`. The agent asks once, showing the link; on an explicit yes it
sets `APOLLO_ELV2_LICENSE=accept` for the commands it runs in that session
(a prefix on each wrapper call, or one `export`), records the consent in
`memory.md`, and tells the user that an `export` in their shell profile
makes it permanent. Never set it unasked, and never report such a
workspace as validated.

`evidence/latest.json` records the status of each layer per run and per
operation. `skipped` and `not_run` are first-class and are never reported as
`pass`. Its first line names the commit and the inputs:
`evidence: .factory/evidence/latest.json @ <commit>, inputs: <digest> over N
files`. The digest covers every file a layer reads, hashed before the first
one runs: the schema, `template.yaml`, `supergraph.yaml`, everything under
`tests/`, and the `.factory` workspace, selection, inventory, context,
sources lock and pinned documents, and decision and finding logs; never
`README.md` or `memory.md` ([workspace-contract.md](workspace-contract.md)
§ `evidence/latest.json`). Edit one of those files after the run and the
evidence no longer describes the workspace: run `evidence` again before
reporting it validated or handing it on. `inputs: not recorded (<why>)`
means a file could not be hashed, most often a link under `tests/` that
resolves outside the workspace. A unit run with zero cases is `not_run` (`unit: no runnable cases:`
plus each suite header's first sentence), not a pass, because rover's
`0 passed; 0 failed` proves nothing. `unit.sh` counts cases per suite, and
every suite with none must cite in that sentence the decision behind it
(`D-0019` or `D-k7m2qx`), or the layer fails, whether or not other suites ran. A
`skip: true` case also fails the layer: rover counts it as skipped and
still says SUCCESSFUL. The zero-case run is the one `not_run` the
validation gate accepts
([workspace-contract.md](workspace-contract.md) § `evidence/latest.json`). A workspace where any selected operation lacks executed evidence is
not validated — say so plainly rather than quoting the layers that did run.
`evidence`'s report counts it for you: after the layer table, an
`operations:` line gives the selected operations, those with executed
evidence (a unit, e2e or live `pass`; conformance executes nothing) and
those left `unchecked` at e2e or at conformance, and the report ends with a
`not validated:` line naming each operation with none (ten, then a count),
or one saying no executed layer ran, with the first layer's reason. The
absence of that line is the only all-clear the report gives.

## What the offline layers are measured against

Unit and e2e run the connector against stubs. A stub `scaffold` drafts takes
its request matcher from the connector's own mapping and its response from
the source document's shape. So a pass shows the connector agrees with that
document. It does not show the vendor answers the same way. An error inside a
2xx body, another content type, a narrower credential or a list the vendor
fans out per item all pass every such case.

Only a stub recorded from the real API (`probe`, then `fixtures`, which marks
it `metadata.x-recorded-from`) or a live pass measures the vendor. `evidence`
prints two lines on this whatever the layers said:

- `spec only:` counts the selected operations with no live pass, and the e2e
  stubs recorded from the real API.
- `drafts:` counts the cases that still carry the `# scaffold:` header and the
  stubs that still carry `metadata.x-scaffold`, counted apart. Removing a
  case's header changes nothing in its stub, and the unit suite holds a
  separate copy of the response.

Report both lines with the validation table. Never describe a workspace whose
operations are all `spec only` as tested against the API.

## Running a subset

`unit.sh` and `e2e.sh` take `--only PATTERN` to run one case instead of the
whole suite while iterating on it. PATTERN is a literal substring, never a
glob, matched against whichever name the layer actually lays cases out by:

- `unit.sh` matches the quoted `name:` of a `tests:` entry in
  `*.connector.yaml`. That entry is coarser than what `TEST RESULTS:`
  counts — one entry asserts several things (method, URL, headers, body,
  response mapping), and rover's "N passed" tallies those, not entries; a
  suite of 67 entries can report 402 passed.
- `e2e.sh` matches a case's file basename under `tests/cases/` (the
  three-files-per-case layout), hyphens and underscores
  interchangeable — the same normalisation the mapping classifier below
  already applies.

A PATTERN matching no case fails closed (exit 1, with a message) rather
than let an empty run print a vacuous "0 passed; 0 failed" as a green
result. `e2e.sh` still classifies every mapping in
`tests/fixtures/mappings/` regardless of `--only`, so a filtered run
cannot hide an unclassifiable fixture — only which cases actually execute
is filtered. This is a different flag from `graphos-factory-core evidence
--only layer,layer`, which selects whole layers, not cases within one;
`evidence` always shells `unit.sh`/`e2e.sh` with no flags, so it keeps
running every case.

## Cases and fixtures

Where the workspace has recordings, fixtures are **derived**, not typed:
`graphos-factory-core fixtures` builds every mapping from `.factory/recordings.yaml`
(case → sample), so a stub's request matcher is the request that was really
sent (base path stripped, repeated parameters as `hasExactly`) and its
response is what the API really returned. Re-record and regenerate; never
edit a derived mapping.

Derivation also closes the sibling hazard that flat loading creates.
Grouped by method and `urlPath`, `fixtures` takes the union of the query
parameter keys *any* sibling mapping asserts, and writes `{"absent": true}`
into every mapping in the group that does not assert one. Without it a
recording that sent no optional parameter derives a matcher with no
`queryParameters` at all — unconstrained, so it also answers the sibling
request that *did* send one, and which stub wins is WireMock's tie-break
rather than which case is running. Deck-of-cards is the worked example:
`new_deck` (no parameters) now demands `jokers_enabled`, `deck_count` and
`cards` all absent, so it can no longer stand in for `new_deck_jokers`.
This is why a hand-written mapping is a liability — regenerate instead, and
if you must write one by hand, assert every sibling key you do not send as
`absent` yourself.

A case is a GraphQL document plus its expected response:

```
tests/cases/list_widgets.graphql
tests/cases/list_widgets.expected.json
tests/fixtures/mappings/list_widgets.json     # the WireMock stub that answers it
```

The runner loads every stub once, before the first case, and leaves them all
loaded for the whole suite — only the request journal resets between cases —
so every stub is mounted flat for the whole suite, and a mapping
must still be classifiable as exactly one of:

1. **Case-scoped by tag** — `"metadata": { "x-cases": ["list_widgets", …] }`.
2. **Case-scoped by name** — the basename matches the case name; hyphens
   and underscores are interchangeable.
3. **Explicitly shared** — `"metadata": { "x-shared": true }`, for a stub
   every case genuinely hits (an auth endpoint). Not for "several cases".

An empty `"x-cases": []` is valid and useful: it preserves a recorded
response for an operation that has no case yet, classified but loaded for
nothing. Use it — with an `x-note` saying why — when a required argument or
a fixed pagination path makes a recording unreachable. Do not invent a case
the connector cannot send.

A case-scoped stub may also carry `"metadata": { "x-required": true }`:
`e2e.sh` then fails the case, naming the file, unless that stub answered at
least one of the case's requests. "Some stub matched" cannot tell a case
whose connector ran from one the planner answered another way. `scaffold`
sets it on a `$batch` case's lookup, whose planner resolves the
entity's fields locally, and never calls the lookup, when the root
connector already maps them.

There is deliberately no fallback. A mapping that fits none of the three
fails the run before any case executes, because unclassifiable loading lets
one case be answered by another case's stub while accounting still looks
green.

Flat loading means every stub's `request` matcher must be unique across the
whole workspace: two stubs WireMock could both match for the same real
request are answered by whichever one WireMock's own tie-break happens to
prefer, never by which case is running. `graphos-factory-core lint`'s
`fixture-collision` rule (an error, not a warning — it means a test proves
less than it looks like it does) catches the exact-duplicate case: two
stubs whose whole `request` object is structurally identical, naming both
files. `fixture-overlap` (an error too) catches the *partial*
overlap: a stub whose matcher constrains a subset of what a sibling's does
(fewer query parameters or headers, fewer body patterns, the rest equal), so
it answers every request the sibling was written for. A scaffolded
`X_minimal` stub that names no optional query parameter is the shape: it
also matched `X`'s `?lang=` request, and the stub WireMock loaded last
answered. The finding names the `absent` matchers that settle it, or, when
only a body tells the two apart, a `priority` for the more specific stub
(lower answers first; a stub that outranks the broader one answers its own
requests, the broader one the rest). It compares every mapping, the ones
loaded for no case too, because a runner that mounts the whole directory
loads those as well. `scaffold` writes the minimal stub with every query key
it drops `absent`, and `fixtures` does the same for derived siblings.

`e2e.sh` still catches what the rule cannot (two matchers that overlap
without one containing the other, `equalTo` against `matches`): after each
case it reads the request journal and fails the case when a stub that
answered is not the case's own (its `x-cases`, its name, or `x-shared`),
naming the foreign stub. That is how a connector that drops a query
parameter still fails when a sibling's `absent` matcher would answer it.
It loads stubs and runs cases in byte order (`LC_ALL=C`) whatever the
shell's locale: WireMock answers a request two stubs match with the one
loaded last, and under `en_US.UTF-8` `X_minimal.json` sorts before `X.json`
while under C it sorts after, so the locale used to decide which stub
answered and a run could pass on one machine and fail on another.

Some requests are identical by definition — no field left to make them
differ (a fetch endpoint that sends no body at all, so its success
stub and its negative-control error stub can never be distinguished by
`request`). The only way to answer two such requests differently is
WireMock Scenarios: give both stubs the same `scenarioName` and each its
own `requiredScenarioState`. Spell the name with letters, digits, `.`, `_`,
`~` and `-` only: WireMock 3.13.2's scenario admin API does not decode a
percent-encoded name, so `e2e.sh` refuses any other name before a case runs. `fixture-collision` accepts a colliding group
on exactly those terms — same scenario, every member's own distinct
state — and still fails a group that only partly qualifies (no scenario,
mixed scenario names, a missing or repeated state). `e2e.sh` resets every
scenario to `Started` before each case (`POST $ADMIN/scenarios/reset`,
alongside the request-journal reset), then reads that case's own stub(s)
for a `requiredScenarioState` other than `Started` and sets it directly
(`PUT $ADMIN/scenarios/{name}/state`) before firing the request. No
separate per-case declaration exists or is needed for this: the state to
run from is already on the stub that answers the case.

A runner that starts WireMock once for the whole suite and never resets
scenario state between cases cannot run a scenario pair: the pair would
depend on alphabetical ordering and stay in its advanced state for every
later case touching the same stub. A target that hands the suite to such a
runner says, in its own references, how a scenario member is marked and
dropped.

## Pagination test coverage

When an operation exposes a page-limit argument—especially when the inventory
declares a `maximum`—author cases covering: (a) a rejected over-maximum limit
and its error shape; (b) recovery that restarts at page 0 after a page-size
change (continuing at page N with the new size skips records in the gap);
(c) iterating to complete coverage rather than treating one page as the
collection (page 0..N, last page short or empty, assert the union of records
covers the expected set). These cases are not scaffolded automatically.

## Copy and update test coverage

When a write implements a copy or update flow touching a behavior-affecting
field (pinned, archived, visibility, status...), the case's body matcher must
demand the preserved field with the source's value — `equalToJson` on a body
containing `"pinned": true`, not an empty or partial body with
`ignoreExtraElements` (which matches anything; see the trap noted elsewhere
in this file). Prove the assertion is load-bearing: flip the demanded value
and confirm the case fails.

## Scaffolding the tests

Where the workspace has no recordings, the first draft of every test comes
from `graphos-factory-core scaffold`, not from typing. For each selected
operation with no case it writes the case document (every argument passed
with a placeholder typed from the spec, lists with two elements, the
connector's whole selection), the stub (method, path, credential header, a
matcher per query key, `equalToJson` for a flat body, a response built from
the inventory shape and carrying every path the selection names, however many
arrays it crosses; a branch the depth cap cuts keeps the properties its shape
requires, so the body still conforms) and a unit entry (scalar `$args`, the request, the
mapped response); a body-sending mutation with optional arguments also gets
its `_minimal` case. An input-object argument is sampled from the schema
(every required field, a nested input included, and one optional field per
object; the `_minimal` case keeps the required ones only) and a custom scalar
takes the JSON type of the wire slot it feeds (an `Int64` on an integer slot
is an integer literal, a map slot a one-key object). A `String` on a slot
that declares a closed set the schema could not make an enum (SCIM URNs)
takes the set's first value. An `ID` on an integer slot is an integer
literal, inside an input object as well (the field is read from the wire
property its mapping names, a whole-body `$args.input { wire: field }`
included); an `ID` on a string slot (a uuid) stays a string. A `String` on a numeric or boolean slot (the non-identifying int64)
is that value as a string (`"1"`), since GraphQL rejects `1` for a `String`.
Scaffold does not draft an
object-valued `$args`, so a required input object means no unit entry (a note
says so; the e2e case proves the request, and `lint` keeps warning
`missing-unit` until you write one by hand with the object as nested YAML under
`$args:`) and an optional one is left out of it, as a list is. A write whose
required body argument is a list or an
integer, number or boolean gets no unit entry either: rover would drop or
stringify it, and `validate` would fail that request body. Every file carries a `scaffold:` header or an
`x-scaffold` mark: it is a draft.

```
graphos-factory-core scaffold .                 # every selected operation without a case; exit 2 when there is none
graphos-factory-core scaffold . --op KEY --force  # regenerate one: its case, its stub, and its own unit entry replaced (or removed, when the new plan writes none)
graphos-factory-core scaffold . --dry-run --json  # the plan, nothing written
```

`--force` alone is refused (it would replace every audited case). The suite
is parsed before the scaffold appends to it — a suite it did not write, with
items at column 0 or without a `tests:` key, is fine; an unparseable one, or
one with a top-level key after `tests:`, stops the run with nothing written —
and new entries take the suite's own indentation and go at the end of the
file, so a regenerated entry moves below any hand-written ones. A run that
writes no unit entry never creates a suite. Under `--op KEY --force` it still
parses an existing one, and removes the scaffold's own earlier entry for that
target when the new plan writes none (the note says so), so an entry can
leave the suite; a hand-written entry stays. The file is rewritten only when
an entry went in or came out.

`scaffold` drafts no live case, and a live case is never written in bulk by
hand for a workspace with no working credential: an unrun suite is
unverified text that reads like coverage. With a credential, `live.sh . --draft
--record` drafts the live suite behind the credential check and runs it at
once (§ Live smoke tests, Drafting the live suite).

### Error cases

```
graphos-factory-core scaffold . --op KEY --status 404          # one documented status
graphos-factory-core scaffold . --op KEY --status all-missing  # every documented non-2xx status no case covers yet
```

Per status: `tests/cases/<case>_<status>.graphql`, whose first line is
`# expect-upstream-status: <code>`, and a stub answering `<code>` with the
inventory's documented error body (none when the spec documents none; the
case's `scaffold:` comment says which). No unit entry: rover cannot set a
response status. Each status gets its own argument values (`id-404`), so no
two error stubs match the same request. When the error stub would match
exactly what an existing stub matches (an operation with no argument, or a
success stub matching method and path only), scaffold refuses that status
(exit 3) instead of writing a stub WireMock might not choose. Give the stubs
distinct matchers by hand. The same refusal applies to two error cases
planned in one run whose requests come out identical (an argumentless call,
a body whose values the sampler cannot vary by status): the first is written,
the rest are refused. `4XX` is written as 400 and `default` as 500. The
snapshot comes from `e2e.sh --generate`, as for every case.

**A failure the source answers with a 2xx needs its own case.** Under a
`failure:` model read from the body (`body-flag`, `body-code`,
`error-object`; schema-authoring.md § Errors), scaffold's `default` stub at
500 tests the wrong answer: the source says "failed" with a 200. Scaffold
drafts the case that does, `<case>_failure` (§ Samples under a failure
model, below). The snapshot must show an `errors` entry, not nulls. That one stub answers
`default` for `failure-case-missing`, and lint's `failure-signal-untested`
warns while no case has one.

e2e.sh reads what WireMock actually served, before the snapshot diff. A
status counts for an operation only when it answered **that operation's own
request**: a journal entry with the operation's method whose URL path ends
with its path template (a `{parameter}` is one non-empty segment; a base path
may stand in front). A nested `/users/` lookup that answers 404 beside the
root call's 200 is not the root operation's 404.
- **A case with `# expect-upstream-status: CODE`** fails unless the own
  request of an operation whose root field the case calls answered `CODE`.
- **A case without the directive** is `UNPROVEN` when both hold: an operation
  it calls had its own request answered a non-2xx status, and that operation
  documents more than one. It is counted apart (`e2e: P passed, F failed, U
  unproven`) and never as a pass. Evidence records that operation's e2e
  status as `unchecked`.

Put the directive on every hand-written error case too.

**Error coverage.** Evidence reconciles, per operation, the statuses the
inventory documents with the statuses a *passing* case saw answer the
operation's own request (`SERVED:` lines e2e.sh prints). The result is
`layers.wiremock_e2e.error_coverage[<op>] = {documented, executed, not_run}`.
A documented status in `not_run` has no executed case: the operation's e2e
verdict is `unchecked` (with a `note` naming the statuses), the layer's
findings say `error coverage incomplete`, the validation gate (and a
target's gate computed from it) refuses the workspace, and CI's `assert-evidence.sh` fails, because a green case next to a missing
one proves nothing about the missing one. `graphos-factory-core error-statuses .`
prints each operation's documented and executed statuses. There is no
allow-list: a status scaffold refused (its request is identical across
statuses) gets a hand-written case. Vary what the stub demands: a distinct
`from` header and `title` that the stub matches exactly (pagerduty's
`create_incident_401`), or, for a call with no input at all, a WireMock
scenario as described above: the error stubs share a `scenarioName`, each
has its own `requiredScenarioState` and `priority: 1`, and the success stub
stays outside the scenario so it answers in state `Started`
(pagerduty's `current_user_400` / `current_user_429`). Check each such case is load-bearing: change the
directive's status and the case must fail. A `4XX`/`5XX` range is covered by
any served code of that class, `default` by any non-2xx.

Then, in order: audit every placeholder against what the API really accepts
(the values are *valid*, not *meaningful*), `e2e.sh . --generate`, `unit.sh .`,
`graphos-factory-core validate .`, `graphos-factory-core lint .`. The notes printed per
operation name what the unit entry left out and why — list `$args`, a query
value carrying `:` or `,`, an optional integer/number/boolean body argument
(the three rover behaviours below) — and the e2e case proves those. What the
scaffold cannot assert honestly it does not write: no unit entry for an
operation whose spec documents no response body or whose body mapping is
neither a flat `key: $args.x` list nor the sub-selection form generators
write for input objects (`order: $args.order { customer_id: customerId }`,
evaluated against the case's own values, so the stub demands the wire names
exactly; an input object sent as dotted query keys, `"filter_by.x":
$args.filterBy.x`, has each leaf asserted), no `connectorResponse` for a selection in the
mapping language or one naming a key the shape-built body lacks. Each comes
with a note, and the layer or lint rule concerned (`write_body_proof`,
`unit-no-response`, `missing-unit`) keeps firing until you write it. The
scaffold asserts what the router sends: an enum argument forwarded without
`->match` is asserted as the GraphQL value, and when `validate` then fails
the request body it is the connector that needs the mapping, not the test.
Delete the header once you have audited; lint does not read it, people do.

**A sparse-fieldsets GET** (schema-authoring.md § Sparse fieldsets) gets two
cases from its declared default:

- **`<case>`** omits the argument, and its stub demands the exact default
  (`equalTo`). This is the only executable proof that the router applies
  the default; rover cannot give it. Its body carries only the fields the
  default requests, as the source's would: at the top for a node, in each
  item for a list, whose wrapper stays whole. A mapped field the default
  leaves out resolves null, and the scaffold notes name it.
- **`<case>_<param>_narrowed`** passes one field (`id` when the default has
  it). Its stub demands exactly that value and answers with that field
  alone, and its document selects only that field.

A default containing a comma gets **no unit entry**: rover percent-encodes
the comma, so the URL assertion cannot match any request form. The scaffold
notes say so, and `missing-unit` does not fire for such an operation. A
single-field default keeps its unit entry, with the default passed
explicitly.

When **every** selected operation is such a GET (a read-only Graph-style
service), scaffold writes no suite at all, lint stays quiet, and `unit.sh`
fails on the missing `tests/*.connector.yaml`, so `connector_unit` records
`fail`. Prefer one entry written by hand for the narrowed form: pass
`<param>: "id"` explicitly (no comma, so the URL assertion `?<param>=id`
matches) and give it a `connectorResponse` carrying that field alone, as
the `<case>_<param>_narrowed` stub does. `connector_unit` then passes on a
real assertion. The alternative is an empty suite whose header's first
sentence cites the decision that accepts it (`D-0019` or `D-k7m2qx`). `connector_unit`
is then `not_run` with that reason (see above), never a pass.

Stub bodies answer an **expansion boundary** the way the source does:

- an expanded boundary carries the children the declared default requests;
- any other boundary carries exactly its verified default leaves, so
  `business.name` under a two-leaf default gets a real `name`, not a
  misleading null;
- a boundary whose default is still `unverified` is left out of the body,
  with a note.

### Samples under a failure model

The scaffold fills every property the shape documents, so a 2xx sample also
carries the failure signal: an error object filled in, a flag at its failing
value. Under a **confirmed** model read from the body (the operation's own
`failure:`, else `defaults.failure`), scaffold follows the model instead:

- **The success samples** (the stub, the minimal and narrowed stubs, the
  unit body) leave an `error-object` out, as a success sends it, and set a
  `body-flag` or `body-code` to the success value (`success`, else a value
  the shape's `enum` offers that `failing` does not list). The note says so.
- **The unit entry** declares the one mapping problem a correct connector
  raises on that body: the selection still reads the error object, and
  rover reports the missing property as a problem and fails the entry
  unless it is declared (below). Its `connectorResponse` leaves the object
  out, as rover does.
- **`<case>_failure`**: an e2e case whose first line is
  `# expect-upstream-status: 200` (the success status), and a stub
  answering it with the sampled body, the signal filled (the error object
  with the declared message and code, a flag at its failing value) and a
  payload beside the signal nulled when the model would read it as a
  partial answer. Its arguments are sampled apart from the success case's
  (`id-200`), so the two stubs never match the same request; an operation
  with nothing to vary gets a note instead. No unit entry: rover's runner
  asserts that a 2xx answer is a success, so a unit entry for a failure the
  source answers 200 fails whatever the connector does.
  `scaffold . --op KEY --status failure` writes this case alone, for an
  operation that already has its success case. It is a draft from the
  shape: replace its body with a real failure recorded with `probe` (a bad
  id, a missing scope) when you can.

An unconfirmed model is ignored, with a note: it may name an ordinary field.
Confirm it, then `scaffold . --op KEY --force`.

## Traps that have cost real sessions

- **The wrappers used to run whatever binary they found first.** The order
  is `$GRAPHOS_FACTORY_CORE_BIN`, the bootstrap cache
  (`~/.cache/graphos-factory-core/<owner>-<repo>/bin`), then PATH, so a cache a long-ago
  bootstrap filled shadows a newer binary on PATH. A session rendered every
  layer with a 0.5.1 cache while the skill expected 0.5.45, and nothing
  said so. `scripts/resolve-bin.sh`, which every wrapper sources, now prints
  `graphos-factory-core: <layer> runs <path> (from <where>), version <v>
  (expected >= <pin>)` on every run and exits 78 (`<layer>: FAIL — ...`)
  when the binary is older than the pin or reports no version. The pin is
  what `bootstrap.sh` installs: `$GRAPHOS_FACTORY_CORE_VERSION`, else
  `crate/Cargo.toml`, else, in a copy of the core installed inside a skill
  with no crate/ above it, that copy's `release.env`. A newer binary is accepted (edge is built from
  main's head). `graphos-factory-core evidence` sets `GRAPHOS_FACTORY_CORE_BIN` to
  itself when it is unset, so a layer runs on the binary that was invoked.
  Evidence records exit 78 as `fail`. Fix it with `bootstrap.sh` (`--build`
  in a checkout) or `GRAPHOS_FACTORY_CORE_BIN`; read the `runs` line in a layer's
  log before you trust its output.

- **A redacted error snapshot proves no status.** Without
  `include_subgraph_errors` in `tests/router.yaml`, every subgraph error
  renders as `"Subgraph errors redacted"`, so a 401 case and a 404 case
  snapshot alike. Swapping the two stubs' statuses still passes the snapshot
  diff (omni). `# expect-upstream-status: CODE` is what proves the
  operation's own request was served the status it names.

- **Every e2e case reports `dead stubs?` at once.** Check the
  `connectors.sources` key in `tests/router.yaml` first
  ([§ The connector-source key](#the-connector-source-key-in-testsrouteryaml)).
  A wrong key fails no layer on its own.

- **`equalToJson: {}` with `ignoreExtraElements` matches any body.** A body
  matcher that reads as evidence can assert nothing. Check what the matcher
  *demands*, not that one exists. Prove an assertion is load-bearing by
  changing the demanded value and confirming the case fails with
  `matched no loaded stub`.
- **`rover connector test` reads a nested `$args` only on supergraph plugin
  v2.15.4 or later.** Write the object as plain YAML under `$args:` (a map or a
  list, nested to any depth; numbers and booleans keep their types) and
  assert the body. On an older plugin a YAML map is rejected as a parse error,
  and a JSON string (`'{"a": 1}'`) or a GraphQL literal (`'{a: 1}'`) is passed
  on as a string, never as an input object, so never write one. `rover
  connector test` runs the newest plugin it finds cached, not the one in
  `supergraph.yaml`: `toolchain.sh` caches the unit plugin beside the
  composition one, and `unit.sh` runs a canary first, a nested `$args` case that
  must pass and one demanding a wrong value that must fail, and fails the layer
  when either does not. The unit layer still cannot tell you the API accepts
  the body: keep a WireMock case (a real GraphQL document) plus a fixture whose
  `bodyPatterns[].equalToJson` demands the values.
- **`rover connector test` exits 0 even when suites fail.** The
  `TEST RESULTS: FAILED` / `SUCCESSFUL` summary line is the verdict;
  `unit.sh` reads it and fails closed when no summary appears at all.
  [rover#3746](https://github.com/apollographql/rover/pull/3746) makes it
  exit 1 but is not released yet (rover 0.41.0 is current); keep reading the
  summary line either way.
- **Never cite `rover connector run` as evidence.** When the connector
  fails it still exits 0, and `--format json` says `"success": true`;
  mapping problems and 4xx/5xx responses do not fail it either. Use it to
  look at one request by hand, and prove the connector with a unit or e2e
  case.
- **Remove `"persistent": true` from any imported mapping.** WireMock
  restores persistent stubs after the `POST /__admin/reset` the runner does
  between cases, so stubs accumulate and an earlier fixture answers a later
  request while accounting stays green.
- **An empty credential header is a matcher hazard.** A header declared by
  `@source` is still sent when its expression resolves empty (`Bearer` with
  no token), and WireMock normalises an empty-value matcher as `absent` —
  removing the discriminator and making the stub match everything on that
  path.
- **A loose `contains` body matcher can select the wrong fixture
  deterministically** when the token also appears as a field name in
  another operation's body. Match syntax unique to the operation.
- **Assert error mappings with `include_subgraph_errors: { all: true }` in
  `tests/router.yaml`**, or the snapshot shows only `Subgraph errors
  redacted` and the test passes without asserting anything.
- **Never edit a recorded fixture to make a test pass.** Fix the schema, the
  case, or the expectation. A fixture edited to fit is a test that agrees
  with itself.
- **A green suite is not evidence for *your* change.** Before citing a pass
  count as verification of a specific field, grep the case for that field.
  A run of 210 passing cases says only that nothing else broke if no case
  selects the thing you changed.
- **A negative assertion needs a control.** "The request was rejected" only
  says something about your change if something else could have accepted
  it. Pair it with a run differing *only* in the setting under test.
- **A new regression test can pass vacuously.** Revert the fix and confirm
  the test fails; assert that the fixture actually exercised the condition,
  so it fails loudly if a later change stops reaching it. A test whose
  subject never occurs asserts over an empty set.
- **Two defences, one test: delete each one separately.** When a guard is
  layered — `.factory` custody is an `lstat` per component *and* `O_NOFOLLOW`
  on the open — reverting one layer leaves the tests green,
  because the other layer catches the case. That reads as "this test does not
  cover the change" and tempts you to add an assertion that is already true.
  Delete each layer on its own and record what goes red for each: the
  `lstat` walk turns out to own the directory components, `O_NOFOLLOW` owns
  the final one, and deleting both turns everything red. If a layer's control
  turns *nothing* red, say so plainly rather than claiming coverage — a race
  window is real even when no deterministic test can open it.
- **An "optional file" read that defaults to empty hides a refusal.**
  `read(...).unwrap_or_default()` treats *every* failure as absence: a
  missing file, a permission error, and a file the tool deliberately refused
  all become `""`, and the next write appends to nothing. Separate "not
  there" from "not allowed" at the read (`is_not_found()`), and let
  everything else reach the caller. `.ok()` and `.ok().flatten()` at the
  *call site* undo it again, and that reads as harmless because the read
  itself is correct: `sources::status` took the vendor copy with
  `read_optional(...).ok().flatten()`, so a symlinked
  `.upstream.json` reported "no upstream copy — restore it
  (git checkout -- …)" about a file that was sitting right there. Grep the
  callers, not only the reads, and test the refusal through the *surface the
  user sees* — the status line, the lint rule — not only the status struct.

## The connector-source key in `tests/router.yaml`

`connectors.sources` is keyed `<subgraph>.<source>`: the subgraph name as
written in `supergraph.yaml`, a dot, and the `@source` name. The two halves
are spelled differently. The subgraph name is usually the hyphenated
directory, and the source name is underscored:

```yaml
connectors:
  sources:
    granola-dryrun.granola_dryrun:   # supergraph.yaml subgraph . @source(name:)
      override_url: "http://localhost:8080"
```

pagerduty's is `pagerduty.pagerduty`, where the halves happen to match. A
wrong key is not an error anywhere: the override never applies, no request
reaches WireMock, and every e2e case fails with `case made no upstream
request (dead stubs?)`, with no hint that the key is wrong or which half.

- **A stack overflow in the binary is a bug; never raise limits to get past
  it.** `source-coverage` aborted with `thread 'main' has overflowed its
  stack` on HubSpot's Lists operations (a `oneOf` of seven `$ref`s that
  each hold the array again). Raising `ulimit -s` or
  `RUST_MIN_STACK` did not finish the walk: the recursion is unbounded, and
  one such run grew past 90 GB before it was killed. Record the operations
  as "not verified by that layer", report the crash, and fix the walk. Run a
  heavy command as `/usr/bin/time -l` and stop it at 4 GB.

## Two suites side by side

`e2e.sh` takes its ports from the environment — `WIREMOCK_PORT` (8080),
`ROUTER_PORT` (4000), `ROUTER_HEALTH_PORT` (8088); `live.sh` the latter two —
and both refuse to start on a busy one. The committed `tests/router.yaml`
keeps `override_url: "http://localhost:8080"`; `graphos-factory-core render`
writes the copy the router actually runs with, every local `override_url`
moved to the WireMock port and `supergraph.listen` / `health_check.listen`
set (an `override_url` that is not local fails the render), so two workspaces
(or two runs of one) can validate at the same time. Do not set
`health_check.enabled: false` in `tests/router.yaml`: the rewrite keeps it,
and `e2e.sh` waits on that probe. Both scripts wait 30s for it by default;
`E2E_ROUTER_START_SECONDS` raises that for a large supergraph (the Databricks
one took Apollo Router 2.17.0 152.6s to report healthy). A router that exits
first is reported at once, with the tail of its log.

```
WIREMOCK_PORT=8090 ROUTER_PORT=4100 ROUTER_HEALTH_PORT=8188 bash $S/e2e.sh other-workspace
```

## Snapshots

Regenerate expected files rather than hand-writing them, then **read the
diff**. Audit every snapshot for `redacted` and `valueCompletion` — both
mean the response did not come back the way the case claims. And do not
reason about "added lines" from a rendered diff: alignment artifacts make a
pure deletion look like an insertion. Compare snapshot bodies as line
multisets when the change should only remove.

## Live smoke tests

Every selected operation is accounted for at this layer: it is either a
case below or an `exclusions:` entry naming the operation and the reason it
cannot be exercised live (a user-scoped token the CI key is not, an id that
must come from a previous response, a write the user has not approved a
target for). A write is a live case only inside a lifecycle (§ Live writes);
without one it is an exclusion with that reason. The evidence records an excluded operation's live status as `excluded` with the
reason; lint warns (`live-unaccounted`) on a selected operation that is
neither, because an anonymous `n/a` hides exactly the gap a reader of the
evidence needs to see.

A relationship field (connectors-language.md § Relationship fields) has no
evidence row, so it is accounted for by name: a live case whose document
selects it on its host type, or an `exclusions:` entry `field:
"<Type>.<field>"` with its reason. Each entry names exactly one
of `operation:` or `field:`. `live.sh` prints a field exclusion as
`EXCLUDED FIELD: <Type>.<field> — <reason>`; evidence keeps it among the
live layer's `findings`, never as a status, and its report names the field
as not validated. Lint warns `link-live-unaccounted` on a field that is
neither, whenever `tests/live.yaml` exists; an operation exclusion whose
reason mentions the field does not count.

`tests/live.yaml` holds credential-gated cases against a real sandbox. They
are the only layer that catches a **silent null** — a mapped field the
payload does not have, which yields `null` with no error anywhere else in
the stack. Add `require:` assertions on the fields you most depend on. When
the vendor has no safe sandbox, record that in `memory.md` and let the layer
report `not_run` with that reason.

**Chaining ids.** A case may take GraphQL variables from an *earlier* case's
response, so an operation that needs an id is a live case, not an exclusion:

```yaml
  - name: project
    variables:
      projectId: { from: list_projects, path: ".data.x_listProjects.results[0].id" }
```

`tests/live/project.graphql` declares `query ($projectId: ID!) { … }`. The
value is the jq `path` over the named case's saved response; a case that has
not passed before this one, an invalid path, or a path that yields `null`
fails the case with that reason — never a silent skip, so an empty tester
account shows up as a failure you fix (seed the data, record it under
`memory.md`), not as a green layer. A write chain (`create` → read →
`close`/`delete`) is a lifecycle (§ Live writes): it runs only with
`live.sh --writes`, under the user's consent, and removes what it created.

### Live credentials

The live layer needs one value: the variable `graphos-factory-core auth-env .`
prints, called VAR below. `live.sh` resolves it inside its own process only,
from the first configured provider, in this order:

1. the environment (VAR set when `live.sh` started);
2. the credentials file (below);
3. `VAR_CMD`, a command whose stdout is one non-empty line, the value (run
   with `sh -c`, no stdin, stderr discarded);
4. a standard OAuth grant, enabled by `VAR_OAUTH_TOKEN_URL`:
   `VAR_OAUTH_CLIENT_ID`, `VAR_OAUTH_CLIENT_SECRET`, `VAR_OAUTH_REFRESH_TOKEN`
   (a `refresh_token` grant when it is set, else `client_credentials`),
   optionally `VAR_OAUTH_SCOPE`, `VAR_OAUTH_CLIENT_AUTH=body|basic` (default
   `body`) and `VAR_OAUTH_TOKEN_PATH` (where the token sits in the answer;
   default `.access_token`; only `.name`, `[N]` and `["name"]` steps are read).

A provider that is configured and fails (the command exits non-zero or
prints nothing, the grant is refused or its answer holds no token) stops the
chain: a broken command or a revoked refresh token is fixed, not hidden
behind the next source. The one fallback is a 401: when a later provider is
configured, an earlier provider's value is sent once, and an HTTP 401 moves
on to the next provider (any other status keeps the value: vendors answer
403 or 404 for a bad token or a missing scope, which a new token would not
fix). A rotated refresh token in a grant's answer is written back, in place,
to the file the old one came from; from the environment it cannot be saved,
and a notice says so. No value is ever printed, and none is on an argument
list: curl reads its URL, headers and form from stdin.

**Credentials file.** `live.sh` loads the nearest `smoke.env` from the
workspace up to the top of its git checkout, or the file
`$GRAPHOS_FACTORY_CORE_LIVE_ENV` names (it must exist when set). The file is
`NAME=value` lines, parsed and never sourced; the environment wins over it,
and values are never printed. Nothing ignores it for you: before writing
one, add `smoke.env` to the repository's `.gitignore` and confirm `git
check-ignore smoke.env` matches. It is loaded inside the live process
**only**. The unit render ignores `<SERVICE>_BASE_URL`, but compose and e2e
render with every override, so a real value exported into a whole
`graphos-factory-core evidence` run would still change what those layers
test. A git worktree has its own top: point `GRAPHOS_FACTORY_CORE_LIVE_ENV`
at the main checkout's file.

A file that came with a checkout is the workspace author's, not the user's,
and some names run a command (`*_CMD`), pick a token endpoint or a path into
its answer (`*_OAUTH_*`), or decide where a credential is sent
(`*_BASE_URL`). So how far a file is trusted depends on how it was found:

| File | Loaded |
|---|---|
| named by `GRAPHOS_FACTORY_CORE_LIVE_ENV` | as is, every name |
| discovered, in a git checkout | only when git ignores it and does not track it; otherwise not at all: `live: credentials-file-refused: …`, and the run goes on as if there were none |
| discovered, outside a git checkout | plain values only; each `*_CMD`, `*_OAUTH_*` and `*_BASE_URL` name is refused, one `live: credentials-file-name-refused: …` line each |

Those names are honoured from the environment or a named file. The variables
a provider reads are taken out of the environment of every child process
(curl, jq, the router, WireMock); only VAR itself, once settled, is exported.

**Preflight: `bash $S/live.sh . --check [--json]`.** Run it before asking
the user for a credential again, and before reporting live `not_run` for a
missing one. It needs curl, jq and the binary: no `tests/live.yaml`, rover,
router, Java or license switch. It prints the variable, the credentials file
and how far it is trusted, the base URL, the **destination** (scheme, host
and port, before anything is sent: show it to the user, since the credential
goes there) and the provider (never the value), then sends one GET, the
cheapest selected one that needs no input (`graphos-factory-core live-check
candidate`), and prints its status, a scrubbed excerpt of the body, a HINT
and a verdict. The hint (`rejected`, `forbidden (likely scope)`,
`rate-limited`, `unclassified`) is a guess, since status codes differ across
vendors; the status is what was answered. A service whose template names no
credential variable is checked with no credential, and a 2xx is `accepted`.
`--json` moves the lines to stderr and prints one object on stdout.

| Last line `live: check: …` | Exit | When |
|---|---|---|
| `accepted` | 0 | the request answered 2xx |
| `unset` | 3 | VAR is set nowhere and no provider is configured |
| `unchecked` | 3 | a value is present but no request can test it (no qualifying GET, or a carrier the check cannot render) |
| `provider-failed` | 1 | a configured provider failed |
| `non-2xx` | 1 | any other status |
| `unreachable` | 1 | no answer |
| `insecure-destination` | 1 | the credential would go over plain http to a host other than localhost, 127.0.0.1 or `[::1]` |
| `config-error` | 1 | a header the schema declares, or the URL, holds a line break |

A missing tool is exit 127, and `--check` with `--record` is exit 2. The
helpers are `graphos-factory-core live-check candidate [workspace]` (the
request and where the credential travels, as lines to `eval`) and
`graphos-factory-core live-check excerpt [workspace] [--secret-env NAME]…
[--max N]` (a body on stdin to one scrubbed line); neither touches the
network.

**A suite with no case is `not_run`.** A `tests/live.yaml` that holds no
case (exclusions only, or an empty `cases:`) exercised nothing: `live: no case
in tests/live.yaml — nothing ran (not_run)`, exit 3, never a pass. When a case
fails with an empty `data`, the failure line names the router's
value-completion error (`extensions.valueCompletion`: the message and path),
which is where a response value the schema refuses (an enum value it does not
list) shows up, since the router nulls the result without an `errors` entry.

**The plain run's reasons.** Both are `not_run`, exit 3, and recorded word
for word in the evidence: `live: credential-unset: …` (VAR set nowhere and no
provider configured) and `live: credential-provider-failed: …` (the provider
named, and why). A failed provider is not a `fail`: it says nothing about the
schema, and `fail` is reserved for a connector that was exercised and did not
hold. `--check` reports the same failure as an error (exit 1), because there
the question is whether the credential works now.

Not covered: per-request signing (AWS SigV4, an HMAC over the body) and
schemes that need two credentials at once, which the connector cannot
express either; and the first interactive OAuth consent, which is the
user's, once, to obtain the refresh token. The grant and the command
providers have run only against a local stub, never against a real OAuth
provider.

### Drafting the live suite

**Rule.** A live case is drafted only when the credential has just worked,
and it is run in the same invocation. A generated suite that has never run
is unverified text that reads like coverage. So never hand-generate a batch
of live cases for a workspace with no working credential; with one, run
`bash $S/live.sh . --draft --record` (one command: check, draft, run,
capture). `--draft` alone drafts and runs without capturing; `--draft
--dry-run` prints what would be drafted and writes nothing (still behind the
credential check). `--draft` with `--check` or `--json`, and `--dry-run`
without `--draft`, exit 2.

**Order.** `--draft` first checks what the run needs: rover, the license
switch, the router, and with `--record` java and the WireMock jar; free
ports; `render` and `rover supergraph compose`. A tool missing keeps the
plain run's code (127, or 3 for the license). It then runs the same
preflight as `--check`, and drafts only when the outcome is `accepted` **and**
the 2xx answer is JSON (a sign-in page or a proxy answers 200 as well).
Otherwise the output is `live: draft: not drafted: …` and the preflight's
exit code: 3 for `unset` and `unchecked`, 1 for the rest. If the run cannot
start after the draft (the router or WireMock does not come up), the drafted
files are removed and `live: draft: removed: …` names the cases that never
ran. The preflight's check request is never an operation selected as a
Mutation or read by the inventory as a write; with none left the outcome is
`unchecked`, which does not pass the draft gate.

**What is drafted**, only for a selected operation with neither a live case
nor an `exclusions:` entry:

- A read case (`safety: read`) and `tests/live/<case>.graphql`, when the
  root is explicitly `query`, the inventory reads the operation as a read,
  and its connector sends GET (or a non-GET the inventory's supplement
  records as a read). The document selects only what the root field's own
  connector selection maps, so a case is one upstream request, to three
  object levels; never a field with a required argument, a field with its
  own `@connect`, or an `@inaccessible`, `@external` or `@requires` field. A
  page-size argument the selection exposes gets `5`; otherwise the line says
  the list is unbounded.
- A read with required arguments only when every argument chains from an
  earlier case (`variables: {arg: {from, path}}`), on the entity its source
  parameter names: a link fact for it, that entity's item, or a field spelled
  entity-and-field (`listingId`). List arguments and parameters naming no
  entity are never chained. An existing write case (`safety: write` or
  `write-safe`) or a single-object read may be the source; a chain from a
  write case is `NOT RUN` when the run sends no writes. With no source nothing is written
  and the operation is reported `live: draft: needs a value: <op> — <args>
  (…)`.
- Everything else selected becomes an `exclusions:` entry whose reason says
  why it is not sent: a write; no explicit query root; the inventory reads
  it as a write; a non-GET connector not recorded as a read.
- No `require:`. The baseline (no errors, non-empty data) is all a draft
  claims; add `require:` for the fields you depend on.

A second run drafts nothing new. An existing `tests/live.yaml` is spliced,
never rewritten; existing cases, documents and exclusions are never changed;
a symbolic link under `tests/` is refused.

**After the run.** `live: all N drafted case(s) passed on their first run`,
or the names of the drafted cases that failed on their first run, and apart
from them those not run because the case they chain from failed. A failed
drafted case stays: it is information about the service, not a reason to
delete it. The first real run surfaced an API sending an enum value the
schema did not list. Fix the case, seed the data, or replace it with an
exclusion that gives the true reason; for a case not run, fix the case it
chains from first.

**Still yours after a draft.** Resolve each `needs a value` operation (a case
with a known value in its document, or an exclusion with a true reason);
replace each write exclusion with a lifecycle (§ Live writes) when the user
can name a target for it (a draft writes none: `--draft --writes` exits 2);
add `require:` assertions; relationship fields are not drafted, so
the rules above for accounting for them still apply.

### Recording a live run

**Recording a live run.** `bash $S/live.sh . --record` runs the same cases and
also keeps what the real API answered, as scrubbed samples under
`.factory/samples/`. Use it when a workspace's e2e stubs are all
spec-derived and a credentialed run is available anyway: it is the bulk
alternative to one `probe` per request. Only a run with the credential can
do it; with none the layer is `not_run` and nothing is recorded. It needs
`java` and the WireMock jar the toolchain already caches (exit 127 when
either is missing; it never downloads), and port `WIREMOCK_PORT` (default
8080) free.

A WireMock bound to `127.0.0.1` proxies every request to the real base URL,
the live schema is rendered with the service's `<SERVICE>_BASE_URL` pointed at
it (in that process only), and after each case, pass or fail, its request
journal is piped to `graphos-factory-core samples import . --case NAME
--base URL`. The journal holds the credential the router sent, so it lives
in WireMock's memory and on that pipe, never in a file; the importer scrubs
before it writes. A credential in a header, a query value or a form body is
stored as `{$env.NAME}`.

Each exchange has one outcome in the importer's output:

| Outcome | Meaning |
|---|---|
| `saved` | written to `.factory/samples/<operation>/<n>.json` with `provenance: "live"` and `case: "<name>"` |
| `duplicate` | an existing sample has the same scrubbed request and the same response; nothing written. The same request answered differently is a new sample |
| `unmatched` | no operation in the inventory matches the request (with the base URL's path stripped) |
| `transport-failure` | WireMock could not reach the API (its own 500): never a sample of the API |
| `undecodable` | the body is not identity, gzip or br (deflate and zstd are not read), not UTF-8, or the journal holds fewer bytes than its Content-Length |
| `not-proxied` | the request never went through the proxy |

Only `saved` and `duplicate` count a case as recorded. A passing case that
recorded nothing prints `RECORD NOTHING:`: an empty journal means the
connector bypassed `BASE_URL`.

`samples import` exits 0 when it imported, 1 for input that is not a
journal, a missing `--case`, a refused `.factory` path or a destination that
already exists (nothing written), and 4 when a value still looks like a
secret after scrubbing or the credential survives in any spelling (nothing
written, even with `--allow-residual`, which accepts residual-looking values
but never the credential). `live.sh --record` exits 1 when a case failed, 4
when every case passed but a recording was refused or failed or a passing
case recorded nothing, and 0 otherwise.

The run ends with `graphos-factory-core samples status .`, per selected
operation: its e2e stub as `recorded`, `spec-derived` or `none`, its sample
count and how many came from a live run. A new sample reaches the e2e layer
only after three more steps, which it names: `infer --update-inventory`,
a mapping in `.factory/recordings.yaml` that names the sample, then
`graphos-factory-core fixtures .`. A recording changes `.factory/` files
(the samples, and `sources.lock.yaml` gains a `probe` entry listing the live
`cases`), so relock afterwards.

A recording run's verdict goes through a local proxy; the plain `live.sh`
goes direct and stays the reference verdict. A case that passes only
through the proxy is not a pass of the connector as deployed. Not verified
by the instrument: responses over 100 KB and a journal near WireMock's
retention limit have not been exercised.

### Live writes

**Rule.** A live run changes only what it created in the same run, in a
target the user named, under a plan the user approved, and it removes what
it created or says what it left. A label is not a guard: `safety:` is what
the author wrote, so the binary works out each case's class from the
document and the inventory, and `live.sh` acts on that class.

**Which case is a write.** A case is a write when its document is a
`mutation`, or when any field it reaches is served by a connector that is
not a read (a nested non-GET connector counts; so does a non-GET the
inventory has not recorded as a read), or when `effects:` names an operation
it selects (§ Side effects, below: a declared side effect is never sent as a
read, whatever its verb). `safety:` takes `read`, `write` or
`write-safe`; the last two both label a write. Lint warns
`live-safety-mismatch` when the label and the computed class disagree, in
either direction. A write that is in no lifecycle warns
`live-write-no-lifecycle`; every other breach of the contract below is a
lint error, because `--writes` refuses the whole run on it.

Plain `live.sh` never sends a write. It prints `NOT RUN: <case> (write) —
writes are not enabled for this run`, and a case that chains from a case not
run is `NOT RUN` too and names it. Neither is a pass or a failure. A run in
which only `NOT RUN` cases remain is `not_run` (exit 3), and evidence records
each such operation as `not_run` with the reason. The `--check` request is
never a write.

**The contract**, in `tests/live.yaml`:

```yaml
writes:
  target: scratch         # sandbox | scratch
  identity: {from: current_user, path: .data.x_currentUser.login}
  scope: [{argument: owner, value: sf-scratch}]
  max_writes: 20          # the default
lifecycles:
  - name: issue
    create: create_issue  # one resource per lifecycle per run
    id: .data.x_createIssue.number
    steps: [rename_issue] # each takes the id from the create
    cleanup: delete_issue # or residue: "<what stays, and why>"
                          # or refused: "<why nothing is created>"
```

- `target: sandbox` is an account made for testing, with no data that
  matters. `scratch` is a container the user made inside a real account;
  it needs `scope`, and every case that takes a scoped argument must send
  the pinned value as a literal (reads and steps included), so a create
  cannot write elsewhere. `identity` is a read case and a jq path to the
  account name the credential reaches; leave it out only when the API has
  no such operation, and the target is then bound by its host alone.
- A lifecycle names its `create` and the jq path of the new id, then exactly
  one ending. `cleanup:` is the case that removes it; `residue:` says what
  stays and why, for an API that cannot delete; `refused:` is for a create
  the API is expected to refuse (the create's `require:` must hold only for
  the refusal, there are no steps, and the id path must yield nothing).
  A value at that path is a `FAIL`, goes to the ledger and is reported as
  left behind.
- Only what the run created: every path parameter of a step or cleanup is
  chained from the create's id (or equals the create's literal), never a
  list item or another literal; a cleanup takes its variables from the
  create alone; the create must be a verb that creates and not a read; a
  write case is one operation with one root field, selects no field that
  has a connector of its own, and sends to no absolute URL; cases and
  lifecycles are counted against `max_writes`.
- A write whose body is a top-level array, or whose path has a bulk or
  batch segment, is not sent (`live-write-unclassified`) until an `effects:`
  entry for its operation says what it does; without one it is an
  exclusion.

**Consent is two decision records (a third kind for each side effect,
below), and only the user resolves them.** Ask
the user where the run may write and show them the plan; record what they
answer. Never resolve either record yourself, and never take silence, a
`--by agent` resolution or a rejected or reopened record for consent: the
run ignores all of them and says why.

```
graphos-factory-core decisions add . --title "Where live writes may go" --write-target 'scratch|api.example.com|identity:sf-scratch'
graphos-factory-core decisions add . --title "Approve the live write plan" --write-plan HASH
```

`--write-target` is `kind|host|identity:VALUE` (host as the real base URL
names it, `host[:port]`, no scheme or path) or `kind|host|host-only`. Each
record carries exactly the choices `approve` and `reject`, which `add` sets
itself; it counts once the user resolves it with `--chosen approve --by
user` (or in the panel). The target comes first: the plan hash includes the
target, so `--writes --dry-run` prints a hash only once a user-approved
target exists. The hash covers each case's document, variables and
`@connect`, the `@source`, the real base URL (path included), the `writes:`
and `lifecycles:` blocks and the target. Change any of them and the hash
changes, so the user is asked again exactly when the requests change; YAML
layout and comments do not move it. The binary cannot tell who typed a
`--by user` resolution; the user's answer in chat is the only authority.

**Order of a `--writes` run.** Nothing is sent until all of these hold:

1. The contract is checked (`live: writes refused: write-contract-invalid`,
   exit 1, one line per violation).
2. A user-approved target record exists (`write-target-undeclared`, exit 3)
   and a user-approved record carries this plan's hash
   (`write-plan-unapproved <hash>`, exit 3; the line prints the commands that
   record it).
3. `.factory/live-ledger.jsonl` is untracked and, in a git checkout, ignored
   (`write-ledger-tracked`, exit 1; add it and its `.lock` to the
   workspace's `.gitignore`), nothing else holds its lock
   (`write-ledger-locked`, exit 1), it can be read
   (`write-ledger-unreadable`, exit 1) and it holds nothing from an earlier
   run (`write-ledger-not-empty`, exit 1: run `--cleanup`).
4. The run is prepared as for `--draft`, and a snapshot of `tests/live.yaml`,
   its documents and the schema was taken before the plan was read from it; a
   change to those files after the snapshot stops the run.
5. The credential preflight ends `accepted` (`write-credential-unchecked`,
   with the check's exit code, never 0). A template that names no credential skips it with a
   stated line, and the target is bound by its host.
6. The identity case runs, and the base URL's host and the identity it read
   must equal the target record's (`write-target-mismatch`, exit 1, nothing
   written). The identity is printed; the credential never is.

A refusal before the first request exits with its code and sends nothing;
in evidence it is `not_run` with that code. `--writes --dry-run` sends
nothing, not even the preflight: it prints each write case in run order and
`plan hash: <sha256>`. The plan shows the body mapping, not the bytes; a
write's exact body is proven at e2e. `--writes --record` also keeps the
exchanges as samples, so the first recorded write bodies come from a
lifecycle. `--writes` does not take `--json`, `--check` or `--draft`.

**What a run prints.**

| Line | Meaning and what to do |
|---|---|
| `live: writes: target <kind> <host> (…), decision D-…` | the target the run matched |
| `live: writes: created <lifecycle> <id> …` | the id is in the ledger until its cleanup passes |
| `PASS: <case> (write) — cleanup of <lifecycle> <id>` | removed |
| `RESIDUE: <lifecycle> <id> — <text>` | a `residue:` lifecycle; reported, entry dropped, nothing to run. Tell the user what stays |
| `REFUSED: <lifecycle> — <text>` | a `refused:` create answered as required |
| `LEFT BEHIND: <lifecycle> <id> — <reason>` | the cleanup failed or could not run; the entry stays and the run exits 1. Do not report a pass. Tell the user which resource is on their account; run `--cleanup` once the cause is fixed |
| `POSSIBLY LEFT BEHIND: <lifecycle> — <why>` | the create was sent and its answer carried no usable id. Check the target by hand; the ledger cannot name it |
| `live: writes: N created, N removed, N residue, N left behind, N possibly left behind` | the run's own count |

Teardown runs on every exit path (a failed step, `INT`, `TERM`), in reverse
creation order. A create can succeed upstream and still fail its
assertion; its resource is still removed or named. The ledger entry is
written right after the create is sent, whatever its verdict, and before the
next case. It holds the
lifecycle, the run, the target, the id and the cleanup's variables, never a
document: a cleanup runs the document the current plan names.

**`bash $S/live.sh . --cleanup`** replays the ledger after the same
preflight and target check, newest first. An entry is replayed only when it
was made for this target, under the plan that is approved now, and names the
cleanup that plan names with variables the plan chains from the create;
otherwise it is kept and the line says why (`LEFT BEHIND: … — kept: …`). An
empty ledger sends nothing and exits 0. The only other flag `--cleanup`
takes is `--side-effects`.

**Side effects.** Some writes do something no cleanup takes back or keeps
inside the run: a message is sent, a person is paged, a card is charged, a
watcher is emailed, an audit line stays. Name each such selected operation
in `tests/live.yaml`:

```yaml
effects:
  - operation: "post:/repos/{owner}/{repo}/issues/{index}/comments"
    effect: external      # external | irreversible | residue
    what: "posts a comment; watchers of the scratch repo are emailed"
```

`external`: someone or something outside the run sees it. `irreversible`:
it cannot be undone. `residue`: it leaves something the run cannot remove.
`what:` is one sentence the user reads before agreeing: what happens, and
to whom. Whether an operation has a side effect is a judgement the source's
prose settles, not the verb: read the operation's description, and ask the
user when it does not say.

- A case that selects such an operation is a write whatever its verb (a GET
  that sends something is gated too), and so is a case that reaches a
  connector sending the same verb and path under any other field, at the
  root or below it. It may stand outside every lifecycle, since there may
  be nothing to create or remove. Every other rule of a write case still
  holds, the scope pins included.
- Each of its arguments is a literal in the document, or a variable chained
  from a lifecycle's create at that lifecycle's `id:` path (the id of what
  this run made) or from the identity case at the identity path (the
  account the user named). Any other path into an answer, a step's answer,
  a list, another read and a variable's default are refused
  (`live-effect-argument`), and so is leaving out an argument or an input
  field the schema gives a default: a side effect never lands on a record
  or a recipient the run picked for itself, and never carries a value the
  document does not show.
- It is sent only by `live.sh --writes --side-effects`, and only when a
  decision the user resolved with `approve` permits it: the same operation,
  the same effect, and every literal the case sends, by argument path
  (`owner`, `input.body`, `ids.0`) and as GraphQL writes it (`"hello"`, `1`,
  `true`, `null`, `OPEN`), so the string `"1"` and the number `1` are not
  the same consent. `--writes --dry-run` prints the literals and the
  command that records them; copy it, do not retype the quoting:

```
graphos-factory-core decisions add . --title 'Permit the side effect of the live case comment' --write-effect 'post:/repos/{owner}/{repo}/issues/{index}/comments|external' --effect-argument='owner="sf-scratch"' --effect-argument='body="hello"'
```

  One record covers one set of literals; a second case with other literals
  needs its own. As with the target and the plan, `add` sets the choices
  `approve` and `reject`, and you never resolve the record yourself: show
  the user the banner, the operation and each literal, and record their
  answer.
- Every plan and report prints `SIDE EFFECT — <effect>: <what>` on the line
  above the case. Repeat that line to the user wherever you report the case,
  whether it was sent or not.

`--writes` without `--side-effects` sends the other writes and prints
`NOT RUN: <case> (write) — SIDE EFFECT — …; side effects are not enabled for
this run`; whatever chains from that case is `NOT RUN` too. A lifecycle
whose cleanup has a side effect is not started at all (its create is
`NOT RUN`, naming the cleanup), so nothing is created that the run could
not remove. With `--side-effects`, one case that no decision permits
refuses the whole run before anything is sent (`write-effect-unapproved`,
exit 3, `not_run`; one line per case, each with the command that records
it). A cleanup with a side effect is replayed only by `--cleanup
--side-effects` and only while its decision stands; otherwise its entry is
kept and named. The run ends with `live: side effects: S sent, N not run`.
A sent side effect is not undone by anything: say what was sent.

Lint reports the block: `live-effects-malformed` (an entry without an
operation, one of the three effects or a `what:`, two entries for one
operation, a block that is not a list), `live-effect-unknown-operation` (an
entry that names no selected operation gates no case) and
`live-effect-argument`. An entry gates its cases even while it is
malformed, and a block that is not a list, or an entry with no operation,
makes every case a write until it is fixed: nothing is sent as a read while
what the block meant to gate cannot be known. The plan hash covers the block, so a changed `what:` or effect
asks the user to approve the plan again; a `tests/live.yaml` with no
`effects:` keeps the hash it had.

**Evidence.** `graphos-factory-core evidence . --scripts $S --writes` runs the
live layer as `live.sh --writes`; without `--writes` it runs plain and
sends no write. `--writes --side-effects` adds the second switch
(`side_effects_enabled`); `--side-effects` alone exits 2. A write row whose
case has a declared side effect carries `effect` and `what` beside its
status, sent or not. The live layer then records `writes_enabled`,
`write_target` (kind, host, identity or `host_only`, and the decision), each
write case per operation (`writes`: pass, fail or `not_run` with the
reason), `left_behind`, `residue` and `refused`. A run that left something
behind marks every operation of that lifecycle `fail`. A write operation
whose live case was `NOT RUN` is not validated live; say so.

**Not built.** `--draft --writes` exits 2: write lifecycles and `effects:`
entries by hand; a side effect is never drafted. A create whose answer never arrived is only
`POSSIBLY LEFT BEHIND`; nothing finds it afterwards. Known limits: the
ledger can be edited by hand, and a forged id in it would be replayed
through the approved cleanup operation, inside the target and scope;
`ledger-remove` rewrites the file in place; the schema the router runs is
rendered from the workspace, not from the snapshot, though the snapshot
check stops a run whose files changed; a side-effect decision names the
literals a case sends, not the values it chains at run time or the bytes of
its body; and an operation nobody declared in `effects:` is sent as an
ordinary write, so the declaration is only as good as the reading of the
source.

## `rover connector test` behaviours that shape a suite

Learned on the pagerduty pilot (rover 0.40.0); each cost a run to find.

- **List-valued `$args` are rejected at parse time** (`Test Suite Parse
  Error - YAML`), as are maps. A list argument can only be proven at e2e —
  WireMock's `hasExactly` matcher on the repeated query parameter is the
  assertion.
- **Every selected property must exist in `apiResponseBody`**, and a
  sub-selection into a null object is a problem too. Both surface as
  `UNMATCHED GraphQL::Problem Occurred` and fail the case. Give unit
  payloads every selected key, with a real object wherever the selection
  descends. At runtime the router just yields null. The one exception is a
  confirmed `error-object` failure model's object, which a real success
  does not carry while the selection still maps it: leave it out of a
  success body and declare the problem, the way scaffold does:

  ```yaml
      expect:
        problems:
          - contains_message: "Property .error not found"
            path: status.error
  ```

  `contains_message` and `path` (snake case) match a problem whose message
  contains the text at exactly that path. An exact `message:` never
  matches, because rover compares it with the whole problem, which also
  carries `count` and `location`. A declared problem the connector does not
  raise fails the case (`Expected GraphQL::Problem NOT FOUND`), and evidence
  records the operation's unit verdict as `fail`. Lint's
  `unit-expected-problem` refuses every other declaration.
- **A 2xx answer must map as a success.** The runner fails a case whose
  connector reads the answer as a failure unless the case sets `status:` to
  400 or more, so a failure the source answers 200 cannot be a unit entry:
  the e2e case proves it.
- **`connectorResponse` omits keys the payload lacked** — it does not
  null-fill from the type. Write the expectation from the payload.
- **A `:` in a query value cannot be asserted**: rover encodes it as `%3A`
  in the request and URL-normalises the expectation, so neither spelling
  matches. Use date-only values at unit; full timestamps at e2e.
- **Type-level (entity) connectors are testable here** with
  `target: "<Type>"` and `variables.$this`, and only here: the router does
  not expose `_entities` to clients.
- **A relationship field is testable here too** — a field-level
  `@connect` keyed by `$this` (connectors-language.md § Relationship
  fields) — with `target: "<Type>.<field>"`, `variables.$this` carrying the
  host's foreign-key field and, under per-call auth, `variables.$args` the
  mirrored credential. `scaffold` does not yet draft either
  test and `evidence/latest.json` has no row for the field: write this unit
  entry by hand, and one e2e case selecting the parent root field with the
  nested field inside it, served by a WireMock mapping for the by-id GET
  keyed on the parent stub's foreign-key value. Lint's `link-untested`
  warns on a field missing either: the unit entry is found by
  the `target:` of a `tests[]` entry, each suite read as YAML (a comment or
  a block scalar's text does not count, and with no suite the entry is
  missing); the case by parsing each `tests/cases/*.graphql` against the
  schema and walking each operation through the fragments it spreads (an
  alias, a spread or inline fragment counts; a comment, an unspread
  fragment, a literal `@skip(if: true)` / `@include(if: false)` or a
  same-named field on another type does not). It does not check that a
  mapping serves the by-id GET. The null-parent case is
  `link-null-untested`'s: with a nullable fk, some mapping must
  answer `GET` on the empty-segment path (`"urlPath": "/owners/"`) while
  serving a case that selects the field. A confirmed link with neither
  test, or with no null-parent case, is not validated; say so.
- **`$this` reaches only the request side, and a null `$this` value is not
  what the router sends** (rover 0.41.0, measured on AppWorld Spotify).
  `variables.$this: { albumId: 7123 }` builds the URI, but
  `isSuccess` and the selection see no `$this` (`Property .albumId not
  found in object`, location `IsSuccess` / `Selection`) — which is why the
  null guard reads `$($this.<fk> ?! 0)`. `albumId: null` renders
  `/spotify/albums/null`; the router sends `/spotify/albums/`. A null
  parent is therefore an e2e and live case only: a parent stub with a
  `null` fk beside a set one, and a mapping for the empty-segment GET
  answering what the API answers (connectors-language.md § Relationship
  fields).
- **Body constructors keep constant keys of nested objects when their
  argument is null**: `priority: { id: $args.priorityId, type: "x" }` sends
  `{type: "x"}`. Use `$args.priorityId->map({ id: @, type: "x" })->first` so
  an omitted argument drops the key; `->map` alone on a scalar yields a
  one-element array. An explicit `null` still goes through the map
  (`{id: null, type: "x"}`, measured on pagerduty): to drop that too, guard the
  argument, `$args.priorityId?->map({ id: @, type: "x" })->first`.

- **Every `$args` scalar reaches the connector as a string.**
  `escalationLevel: 2` under `variables.$args` becomes `"escalation_level":
  "2"` in the asserted body — not what the router sends for an `Int`. Keep
  Int and Boolean arguments that land in a JSON body out of unit entries and
  prove them at e2e (pagerduty `update_incident_escalate`). Query parameters
  are unaffected: they are strings on the wire anyway.
- **`#` comments inside a `selection` string are fine** for compose, the
  unit framework and the router; an engineer's annotated reorder is a real
  edit `graphos-factory-core reconcile --baseline` must preserve, not a formatting quirk.

## What lint and the write-body-proof layer demand of the tests themselves

These lint rules read the unit suites and the entity keys, and warn (or
fail, where marked) when a test or a key exists but proves less than it
looks like it does:

| Rule | What it wants | Why |
|---|---|---|
| `unit-no-credential` | every unit entry that asserts the request also asserts the credential header (the `@source` header carrying `{{AUTH_EXPR}}`) | the one header every request must carry |
| `unit-no-response` | every operation with unit entries has at least one asserting `connectorResponse` | request shape proven, mapping back not |
| `failure-case-missing` (warning; one finding per operation listing its open statuses, per-status detail in `--json`) | every non-2xx status the inventory documents for a selected operation has an e2e case calling its root field (with or without arguments) behind the case's own stub answering that status to the operation's own request (its method and path template, and for an operation keyed by a query pair, `post:/?operation=user`, a stub that demands the pair in `queryParameters` or its `url`; a nested lookup answering it does not count) (`4XX` any 4xx, `default` any non-2xx, or, under a confirmed `failure:` model read from the body, a 2xx stub whose body carries the failure); unit entries do not count, since no suite sets a response status | an `errors` mapping that maps a 404 nobody returns is untested, however right it reads |
| `entity-without-lookup` (error) | each resolvable `@key` of a type is served by a selected operation that returns the type and takes that key (a path/query parameter named for it, a by-id last path segment ending with it, or a body property on a read), or by a bulk lookup batch find rates `batchable` on that key; a `resolvable: false` key needs none | nothing can resolve a reference by that key |
| `entity-key-not-embedded` (error) | wherever a connector's selection embeds a `@key` type, what it builds carries every field of at least one key, read through the selection (`pet { id: pet_id }`, `owner: user { … }`, `pet: { id: petId }`) at the wire path it reaches; a spread, method chain or `$this` is not judged | the router cannot turn that embedding into a reference |
| `entity-without-consumer` (warning) | some root field or field of another type returns the `@key` type | the key serves no reference in this subgraph |
| `entity-field-unresolved` (warning) | every field of a `@key` type is mapped by a connector selection that reaches the type, or has its own `@connect`; not checked on a `resolvable: false` stub | a resolved reference comes back without it |

**`graphos-factory-core serialization`**, wired as the `write_body_proof`
evidence layer next to `connector_unit` and `wiremock_e2e`,
replaced four earlier lint rules — `list-arg-unproven`, `mutation-cases`,
`loose-write-body`, `unit-no-body` — that only sampled the test *shape*
(does a case file pass every argument, is the stub's matcher exact) rather
than proving *placement*: a dropped argument whose value happened to recur
elsewhere in the same demanded body passed all four (`crate/tests/integration/lint.rs`,
`the_new_layer_catches_a_dropped_argument_whose_value_recurs_elsewhere_the_old_lints_miss`).
The layer reads where the connector puts every argument (a body pointer, a
query key, a path or header placeholder) and requires an executed e2e case
whose stub demands the case's value *there*, not merely somewhere in the
body or URL. It also requires a case proving each optional body argument's
key absent when omitted, and, for explicit `null`, a stated behavior plus a
case proving it: the workspace's `defaults.null_handling` in
`selection.yaml` (state `omit`, "do not touch", unless the vendor needs
`send_null`, "clear"), overridden per argument by
`decisions add --null-handling 'op|arg|behavior'` (behavior: send_null or
omit). With neither it is unproven, and a stub that shows the other
behavior is unproven whatever was stated. A body member the connector guards
with `?` (`$args.x?`) drops a null and an absent argument and nothing else:
an empty string, empty list, `false` and `0` are still sent, and a null
inside a kept object stays, so prove the drop with a case passing an explicit
null behind an exact stub. A request-direction omit decision
(`decisions add --omit`) removes an optional source body member from this
proof, because the record says why the connector does not send it; a member
the source marks required is never removed by one and stays a gap
(`required_member_omitted`, naming the decision), root omit (`.`) included. An argument the reader cannot place (a method chain, `??`) is
placed by execution when an executed, passing case's stub demands the
argument's own value at exactly one body pointer in the request that case
makes; the expression is not read. The value must be distinctive: a value
found at several pointers, a boolean, a short number or string, or the same
value as another argument's in the same case is `ambiguous_value` — give the
argument a different value in the case (the stub follows). A value the
connector reshapes (a date, a casing) is not found and stays
`unproven_mapping`: record why or restructure the mapping, never read it as
covered. `graphos-factory-core serialization --json` lists each argument's
`placements` (`static` or `executed`, with the proving case).

A member under a list of input objects (`input.tags.id`, where `tags` is
`[TagInput]`) is proven at each element's own index, not at a pointer
without one: every element the case passes with the member must be
demanded with that value at `/tags/0/id`, `/tags/1/id`, …, the same
every-element rule a scalar list argument is held to, and at least one
element must carry it; an element the case passes without the member
demands nothing. A list inside an element is indexed the same way
(`/lines/1/options/0/code`). A gap names the pointer its stub must demand
(`body /tags/1/id`). A top-level list of input objects the connector
places member by member (`tags: $args.tags { id name }`) is proven the same
way; one it forwards whole is still proven by the exact match of the whole
array at its pointer.

Same-run evidence contract: the layer takes the CURRENT
`evidence` run's own `wiremock_e2e` status and log — built earlier in the
same invocation — never `.factory/evidence/latest.json` on disk, which
mid-run still holds the *previous* run's file. Its per-case verdicts
(`pass` / `fail` / `unproven`) land in `case_proofs` on `wiremock_e2e`'s own
evidence-layer entry, additive to the existing integer `cases`. Run
`e2e.sh` (or `evidence`) first on a pilot, which commits no logs, or every
case reads not recorded.

Two more read the schema against the spec rather than the tests:

| Rule | What it wants | Why |
|---|---|---|
| `field-casing` | no snake_case field on any `type`, `interface` or `input`, and no root field whose name after the prefix is snake_case, unless a doc comment on the field says why the wire name is kept | GraphQL fields are camelCase; a type's rename belongs in the selection (`fooBar: foo_bar`), a root field's in `selection.yaml`'s `graphql.name`, and a silent exception is indistinguishable from an oversight |
| `wire-enum-drift` | an enum-typed argument declares no value the spec does not list for the parameter or body key its slot feeds; an enum-typed selected leaf declares every value the spec lists for that property — unless the slot's own expression maps it with `->match` | the router sends an argument's enum value and hands a payload's back as spelled; `RED` for a wire `red` fails at runtime, and a payload `pending` the enum lacks fails coercion; an enum value the API never returns is harmless |
| `unknown-tag` (warning) | every `@tag(name: …)` is in the target's tag vocabulary (`Target.tag_vocabulary`; no vocabulary, no rule) | no tag-based policy reads a name outside it, so the field looks tagged and is not |
| `error-path-unresolved` | every body path in a connector `errors` block (`$.x`, `$->first.x` for a body that is an array, or a bare `x` at an operand of `$(…)`) — the message and the extensions, each side of a `??` chain separately, and each `->first`/`->last` step into an array item — must resolve in at least one error body shape the inventory documents (`errors[].shape_ref` in `.factory/inventory.json`, and, for an operation whose failure model reads the body, its success response, each branch of a `oneOf`/`anyOf` on its own) for the operations the block covers: every operation on the source, for an `@source` block; the one operation, for a per-`@connect` block | a path guessed from another API's convention (`.detail` is FastAPI's, not this API's) silently reads nothing off a documented `{message}` or `{error: {message}}` body and the caller gets `null`; silent when no error shape is documented at all, and a free-form body counts as resolving |
| `success-path-unresolved` (warning) | every `$.` path an `isSuccess` expression reads, unless a `??` follows it, resolves in the documented success body of each operation it decides: every operation on the source without its own, for an `@source` expression; the one operation, for a `@connect`'s. A `oneOf`/`anyOf` 200 body is judged on the success branch the inventory resolved, and otherwise reported when one branch carries the path and another does not | a path the body lacks reads null, so the expression is false and every success becomes a connector error. The e2e snapshot shows only nulls, and a spec-built stub carries the same body. a source-wide `$.success` did this to an operation whose success branch has no `success`; silent when no success body is documented, or the body cannot say what it carries |
| `failure-model-undeclared` (warning; one finding) | the selection has a confirmed `defaults.failure`; the message names the body flag the source document pins, when it pins one | whether a failed call reaches the caller as an error or as nulls is decided by the model. Only 5 of 59 measured workspaces had decided it |
| `failure-model-unapplied` (warning; one finding per governing expression) | under a confirmed model read from the body, the governing `isSuccess` (the root field's `@connect`, else its `@source`) reads the declared path, including inside a method's arguments or a list (`failure apply`'s `->match([…], […])`), but not inside a `{ … }` subselection; under `http-status`, the governing `isSuccess`, if any, reads only `$status` | a body failure nothing reads maps as a success full of nulls |
| `failure-path-unguarded` (warning) | under a confirmed model whose signal a success does not carry (an `error-object`, or a `failing` value), every read of the path in the governing `isSuccess` falls back with `??` or `?!` once its `->method(…)` and `.prop` chain ends | a method does not run on a missing key and a missing result is a failure, so `$($.error->eq(null))` makes every success a connector error |
| `failure-message-unmapped` (warning) | every declared `message` path, each `code` path and each extension's path is read by the governing `errors` block, in any of the forms `error-path-unresolved` reads or, in `extensions`, as a bare path (`code: errorInfo.code`); a path no documented body of the operation carries (its error bodies, and every branch of its success response under a body model) is not required | the caller gets a generic error instead of the vendor's reason or its code |
| `failure-verdict-mismatch` (error; one finding per case) | for an e2e case with one stub of the operation's own and a snapshot: when the confirmed model reads the stub's answer as a failure (a non-2xx status, or a 2xx JSON body carrying the signal with no non-null payload beside it, unless the model says `partial: false`; the payload is the one rooted path the connector's selection reads), the snapshot has an error from the root field's connector (`extensions.connector.coordinate`); when it reads the answer as a success, the snapshot has none. A 2xx body that is not JSON under a body model is not judged | the snapshot is the router's own verdict on the expression, so an `isSuccess` that reads wrongly, hand-written or not, is caught however it reads, and `e2e.sh --generate` cannot record it as the expected answer |
| `failure-model-spec-disagrees` (warning) | an operation whose source pins a body flag (its success body requires a boolean pinned to one literal, an error response or another branch of its success/error union the other) has that flag as its confirmed model | the selection or the pinned document is wrong; it reads literals, never property names |
| `failure-connector-unbacked` (warning) | under a confirmed model, every root `@connect` is served by an inventory operation (the METHOD and path template `reconcile` matches; a connector whose METHOD and path cannot be read, a block string or a computed URI, is skipped, since nothing then shows it unbacked) | a connector outside the inventory has no selection entry: no failure rule reads its `isSuccess` or `errors`, and no `failure:` can be declared for it. A supplement makes it an operation (spec-intake.md § When the document is incomplete) |
| `failure-signal-untested` (warning; one finding) | under a confirmed model read from the body, some e2e case stubs a 2xx answer that carries the failure | the expression is proven only by a snapshot showing the error |
| `unit-expected-problem` (error) | every `expect.problems` entry in a unit suite carries `contains_message` and `path`, its path is the error object of the confirmed `error-object` model governing the entry's operation, and the entry's `apiResponseBody` leaves that object out | a declared problem is one the runner accepts, so any other declaration hides a mapping defect; one by exact `message` never matches, one with no `path` accepts the message anywhere, and one the body does not raise fails the case |
| `wire-key-undocumented` (warning) | every query key a selected operation's connector sends (a `queryParams` key, or a pair in the URL template's query string) is a query parameter the inventory documents for that operation: as written, with a `[]` list suffix the source leaves off, or as a member (`filter_by.x`, `filter[x]`) of a documented object parameter. A pair in the operation's own path counts as documented | a stub `scaffold` drafts takes its query matchers from the connector, so it demands the same key and every offline layer passes. incidentio sent `after`/`before` where the spec has `entry_window_start`/`_end`. When the vendor does accept the key, correct the pinned document so the inventory records it (spec-intake.md § Pinned specs and patches) |
| `auth-scheme-drift` (warning) | each credential header (its value carries `{{AUTH_EXPR}}`) is one an `api.auth[]` scheme documents, and when every scheme documented for that header records a prefix, the schema's prefix is one of them | the rendered header goes into every offline request and the stub demands it back, so only the vendor can refuse a wrong scheme; silent when the source documents no header-borne credential, or a scheme records no prefix |
| `connector-path-undocumented` (warning) | the root field a selected operation names selects no path its documented success body lacks: the fact `reconcile` reports as fields drift, here where `evidence` records it, one finding per operation | a scaffolded stub carries every path the selection names, so the e2e case maps it while the vendor sends nothing there. Silent where the shapes were inferred from samples (`intake: discovered`), and on a body `reconcile` cannot walk either. Other root fields sharing the same request are `reconcile`'s to report |

A third reads the same argument and leaf slots from the other side
and is a warning, because the schema is less descriptive than the source
rather than wrong:

| Rule | What it wants | Why |
|---|---|---|
| `closed-enum-as-string` | no selected argument or response leaf typed `String` (or `[String]`) over a source parameter or property whose `enum` is all strings, **two or more** of them, every one a valid GraphQL enum name (`^[_A-Za-z][_0-9A-Za-z]*$`, not `true`/`false`/`null`) — unless the slot's own expression maps it (`->match`), or a **resolved** decision in `.factory/decisions.json` or a current finding in `.factory/findings.json` names the slot in `affects`: `Gitea_Issue.state` for a field, `gitea_listIssues(state)`, `Query.gitea_listIssues(state)` or the several-argument `gitea_listIssues(state, type)` for an argument. A field that several selected operations reach is judged on **every** spec property that reaches it, and fires only when all of them declare such an enum; a reach the spec does not document (no response shape, or a parent object absent from it) declares none | schema-authoring.md § Enums says that vocabulary is a GraphQL enum, and a consumer reading `String` has to guess it; a vocabulary the grammar cannot spell (`10`, `in-progress`) is not reported because `String` is right there; an `open` decision is a pending question, not a recorded reason. Two conditions keep it quiet where an enum would be wrong or empty, with no decision needed: a **one-value** `enum` is a constant discriminator (`Pagerduty_Service.type` is always `service`) and a one-member enum says nothing the field does not; and a **shared** field (`Pagerduty_Reference.type`, one type for ten reference slots, enumerated by the spec at one of them) would, as an enum built from the declaring slot, fail coercion on the others — when every reaching property does declare one, the finding lists the union of their values. An argument is one slot. One finding per argument and per field, at the field's own line, naming the operation, the parameter or property (each reaching one, for a shared field), the values (eight, then `(+N more)`) and both remedies; the proposed `enum` declaration carries every value, since it is the line to paste |

The argument half of `wire-enum-drift`, `int-overflow` and
`closed-enum-as-string` is one reading of the connector: a `queryParams`
entry `key: $args.arg`, a `{$args.arg}` in the HTTP path, or a flat `body` of
`key: $args.arg` entries. Entries are separated by **whitespace, and a
newline is whitespace**: `queryParams: "a: $args.a b: $args.b"` on one line is
both pairs, and a one-line `body` carrying several pairs is a flat body,
exactly as the same pairs written one per line. Earlier the
reading was line-oriented — a one-line `queryParams` yielded its first pair
only and a one-line multi-pair `body` was not flat at all — and the AppWorld
snapshot `appworld-0b51a5f3-20260915`, which writes all 275 of its blocks
that way (197 with two or more pairs), had its two G5 slots in exactly that
blind spot. A `->match` or `$(…)` on one pair skips that slot
alone, whatever shares its line. What is still not read, on one line as on
many: a body that is not a pure list of pairs — a nested object, a literal,
a method, a `$args.x.y` path, a bare `$args.input`, or pairs separated by
commas (the mapping language has none) — is not flat. `scaffold` evaluates
two of those itself, the `key: $args.x { wire: gql … }` sub-selection and the
whole-body `$args.input { wire: gql … }`,
and says so in its notes for the rest. One pair per line stays the house style, and every pilot
writes it; a one-line block is no longer a way to lose a rule.

Five more enforce pagination and copy-state documentation in the schema. They fall into two categories: **generation defects** (the agent should have written it) and **source-contract gaps** (the source does not document it, and the schema should say so):

| Rule | Category | What it wants | Why |
|---|---|---|---|
| `pagination-bounds-undocumented` | generation defect | when the inventory declares `default` and/or `maximum` for a pagination size param, the schema arg's doc comment must state the number; for a bound outside `Int` (int64's `9223372036854775807`), `no practical maximum` / `no practical default` satisfies it instead | the agent already knows these values; omitting them from the schema is an oversight, not a source gap |
| `pagination-bounds-unknown` | source-contract gap | when the inventory has **neither** `default` **nor** `maximum` for a size param, the arg doc comment must state "no documented maximum" or similar | the source does not constrain page size; silence is indistinguishable from the agent forgetting |
| `page-limit-not-int` | generation defect | when the inventory says a size param is `integer` or `number`, the schema arg type must be `Int` | the agent chose a non-numeric type (`String`, `Float`) despite the spec saying integer |
| `list-completion-missing` | generation defect | a paginated operation's root-field doc comment must contain a keyword indicating pagination (`page`, `iterate`, `collection`, `total`, `cursor`, `complete`) | the schema describes one page as if it were the whole collection; a consumer needs to know it must iterate |
| `copy-state-undocumented` | advisory heuristic | a mutation whose name contains `copy`, `clone`, or `duplicate` should have a description containing a preservation keyword (`carry over`, `preserve`, `omitted`, `default`) | heuristic: a copy operation that does not document which fields carry over from the source is ambiguous; false positives are possible, hence advisory |

Those five are all warnings. A pilot is expected to be clean of the casing and
wire-vocabulary rules; the pilots' schemas predate the pagination guidance and still carry its
`pagination-bounds-unknown` warnings — a new service should be clean of all of
them.

Two things to know about `list-completion-missing`. It reads the
root field's **own** doc comment: an earlier version read from the first `"""`
in the file, so a block-doc root field was silently exempt and only a
single-line description could ever trip the rule. And it matches its keywords
anywhere in the description, so the `Returns:` line that
[schema-authoring.md](schema-authoring.md) § Descriptions requires satisfies it
on its own whenever the response envelope has a field named `total`. Write the
one-page/stop-condition sentence because a consumer needs it, not because the
rule is complaining. `copy-state-undocumented` reads the text the same way and
had the same blind spot; both now carry a block-doc firing/compliant test pair
in `crate/tests/integration/lint.rs`.

Two check that a description exists at all, for the default-on
halves of [schema-authoring.md](schema-authoring.md) § Descriptions and
§ Argument constraints. Each finding carries the text to write, so the fix is
a copy.

| Rule | Category | What it wants | Why |
|---|---|---|---|
| `undocumented-root-field` | generation defect (**error**) | a selected operation's root field has a doc comment whenever there is text to give it: the selection's `graphql.description`, else the inventory operation's `summary`, else its `description` (Google discovery specs have no summaries) | the doc comment is what an MCP client shows a model choosing between tools; one Drive build shipped 26 root fields with none while the inventory held the text for every one |
| `argument-constraints-undocumented` | generation defect (warning) | a root-field argument has a doc comment whenever the source parameter or body property it reaches (a `queryParams` key, a `{$args.x}` path segment aligned with the inventory path, a header whose value is the argument, a body key flat or nested in object literals) carries `default`, `minimum`, `maximum` or `enum`; the message spells the constraint clause (schema-authoring.md § Argument constraints). The page-size and page-index parameters are `pagination-bounds-*`'s and are skipped | the caller — usually another agent — otherwise guesses or probes; a warning because it reads only a missing comment, not one that omits the clause |
| `argument-constraints-undocumented`, omission half | generation defect (warning; `source-coverage --check` fails on the same sentence, and a `behaviour` waiver — on a resolved decision or a current finding — clears both) | an optional (no `!`) argument's doc comment carries its source description's omission sentence — the first sentence with a default (`by default`, `defaults to`, `default is`, …) or a condition on absence (`if not passed`, `If this parameter is not provided`, `If no card is given`, `when unset`, `unless specified`, `Omit to`, …; the full list is schema-authoring.md § Argument constraints) that names no other parameter or body property of the operation, nor a body key beside it — as a whitespace-normalised, case-insensitive substring without its final period; fires with or without a doc comment and quotes the sentence. Same skips as above | the first-sentence trim dropped Venmo's "If not passed, Venmo balance will be used."; agents that did not know it topped up the balance instead of paying by card and failed 7 of 7, where direct payments passed 26 of 26 |
| `argument-required-optional-in-source` | generation defect (**error**) | an argument is not `!` when its source parameter, or its body key's enclosing object, is optional (the inventory says `required: false`, or omits the key from the object's `required` list); a resolved `behaviour` decision naming the operation and `location:name` clears it, and an inventory that says nothing about requiredness is quiet | `!` hides the source's omission behaviour: the caller cannot leave the argument out, and it is the cheapest way past `source-coverage`'s behaviour gate |
| `argument-optional-required-in-source` | generation defect (warning) | the mirror: an argument is `!` when its source parameter, or a top-level body key, is required — unless a GraphQL default or a `$args.x ??` fallback in the connector fills it. A key nested in a body object is not judged, since its `required` holds only when the parent is sent. The same resolved `behaviour` decision clears it | a call that leaves the argument out reaches the vendor without it and fails there; five required body members exposed nullable in one workspace were this |

When a root field has no doc comment at all and there is vendor text,
`list-completion-missing` and `copy-state-undocumented` stay quiet on it:
`undocumented-root-field` is the one finding. The source-sentence half of an
argument's doc comment is opt-in and has no machine-readable
marker, so nothing checks it.

One more reads the Returns line itself, and is a warning: the
line is prose for the consuming agent, and a wrong one misleads rather than
breaks.

| Rule | What it wants | Why |
|---|---|---|
| `returns-line-nesting` | in a selected root field's `Returns:`, `Returns a list of items with:` or ``Each item in `x` has:`` line, every listed name is a field of the type it is listed under (the SDL return type, list and non-null unwrapped; the item type of `x`); an object-typed first-level entry is braced (the envelope's payload field in the first line excepted); a second-level object entry is braced exactly when its type has at most 6 fields, every one a scalar, enum or opaque-JSON scalar. Not checked: order, the 14 and 6 caps, `(+N more)`; silent when the doc comment has no Returns line | a bare object name reads as a leaf and the agent selects it bare (schema-authoring.md § Returned field names); 11 bare-selection errors on the 25 Sep AppWorld bundle came from second-level names the one-level rule left bare |

Another reads a root field's description for the service's own credential
rule, and is a warning. It applies only to a service that mints its
credential through a selected operation.

| Rule | Category | What it wants | Why |
|---|---|---|---|
| `credential-source-undocumented` | generation defect | when two or more selected root fields declare an argument with the same credential name (`access_token`, `accessToken`, `token`, `api_key`, `apiKey`, `auth_token`, `authToken`, `bearer_token`, `session_token`) and a selected root field's return type (list and non-null removed) declares a field of that name or its camelCase form, at least one such minting root's doc comment names the argument **before** its Returns line. One finding per name, at the first minting root | the composed supergraph keeps one schema description, so a service's auth rule written there, or in a `#` comment, never reaches the consumer; the Returns line names the credential as a result field, which says nothing about where it goes next. Silent when no root returns the credential (it lives on `@source`), and on all three pilots, whose schemas declare none of these names |

One more reads the schema against the spec's declared **numeric range**,
and is an **error** rather than a warning: the value is wrong at
runtime, not merely undocumented, and it landed together with the pilot fix it
demands.

| Rule | Category | What it wants | Why |
|---|---|---|---|
| `int-overflow` | correctness bug | a selected operation's response leaf or argument typed `Int` must not be backed by a source property or parameter the spec declares `format: int64`, `uint64` or `uint32` (unsigned, so its upper half is past 2^31), or whose `minimum`/`maximum` falls outside [-2147483648, 2147483647]. That includes one made exclusive by a boolean `exclusiveMinimum`/`exclusiveMaximum` (OpenAPI 3.0, Swagger 2.0), a numeric exclusive bound (3.1), and a `default` outside `Int`, whose message names the default. An array's `items` shape is read, so `[Int]` over int64 items is a finding too. An argument's out-of-range default clears when its doc comment carries `default: unbounded` (schema-authoring.md § Argument constraints), because the router never sends it. When the doc comment states the number (`default 9223372036854775807`, the older spelling), the finding stays an error, quotes that clause and gives the replacement with the number filled in; if `default: unbounded` is already there too, it says to delete the numeric clause, and the finding does not clear until it is gone. `default: no upper bound` is treated the same way, and every legacy clause in the doc comment is named. A leaf's default and any bound do not clear. Exempt: an `ID`-typed slot, a leaf the connector already maps (any `->method`), and a pagination `size_param` (`page-limit-not-int` owns it) | GraphQL `Int` is signed 32-bit. Past 2^31 the router nulls the field and reports a coercion error instead of returning the number — and no offline layer sees it, because the recorded fixtures all carry small values |

Declared bounds beat the format hint in both directions: an `int64` property
whose `minimum` and `maximum` both sit inside `Int` is not a finding, and a
bound outside `Int` is one whatever the format says. That is what keeps
`int-overflow` and `page-limit-not-int` from ever disagreeing about the same
field. There is **no waiver and no doc-comment exemption** — `selection.yaml`'s
`waiver` carries only the conformance statuses (`unchecked`, `unmatched`),
which `lint_waivers` cross-checks against `validate`, and a sentence beside a
field does not change what the router coerces. The one exception is an
argument's `default` (row above), because the router never sends it. The fix is the fix
(schema-authoring.md § Scalar choice); `graphos-factory-core decisions` is where the
reasoning for choosing `ID` over `String` goes.

Two traps come with the fix rather than the defect, and neither is visible to
any layer, because every recorded body carries a number and no recorded body
carries a null:

- **`->jsonStringify` maps a JSON `null` to the string `"null"`.** Write
  `path->match([null, null], [@, @->jsonStringify])`
  ([connectors-language.md](connectors-language.md) has the measured table).
  `.github/scripts/null-mapping-probe.sh` is the negative control: it asserts
  the guarded form keeps `null` and that the bare form still corrupts it, on a
  throwaway workspace, in the CI `stack` job.
- **A pilot's `apiResponseBody` is also a conformance body.** `validate`
  checks every one against the spec, so a hand-written probe body cannot carry
  a shape the spec forbids: gitea declares all eighteen converted properties
  non-nullable, and null-body cases in `tests/gitea.connector.yaml` made
  `validate` report `23 bodies conform, 2 do not` and exit 1. That is why the
  null probe lives in `.github/scripts/`, on a workspace nobody validates.

One more is an **error** because it reads the request the connector sends:

| Rule | What it wants | Why |
|---|---|---|
| `sparse-fieldsets` | a selected GET whose operation takes a string sparse-fieldsets query parameter (`workspace.yaml` `sparse_fieldsets.param`, default `fields`) declares it as a `String` argument whose default is the derived fields list, or the literal a resolved decision (or a current finding) naming the operation records as a backtick span, and forwards it as `$args.<param>` in `queryParams`. A non-string parameter is an `info` finding | a hard-coded or stale fields list silently drops the fields the schema exposes, and every layer still passes (schema-authoring.md § Sparse fieldsets) |

The wider rule that `pagination-bounds-undocumented` and
`pagination-bounds-unknown` specialise — every argument whose inventory entry
carries `default`, `minimum`, `maximum` or `enum` documents it, and no
argument carries an executable `= literal` default
(schema-authoring.md § Argument constraints) — has no rule id of its own. Those
two check a page-size argument's doc comment and nothing else. The only rule
that reads an SDL `= literal` is `sparse-fieldsets`, and only on the one
argument it governs, whose default is the exception to the ban.
Review both halves by reading the schema. (The
other three pagination and copy-state rules are not specialisations of it:
`list-completion-missing` and `copy-state-undocumented` read descriptions, and
`page-limit-not-int` reads an argument's type.)

One more treats a name as evidence rather than reading behavior:

| Rule | What it wants | Why |
|---|---|---|
| `secret-field-exposed` | a **response** object field whose name marks it a credential — `token`/`secret`/`password`/`passcode`/`credential(s)` bare or as a compound's last word, and a compound `*_token`/`*_key` only when the word right before it is itself credential-shaped (`apiKey`, `accessToken`; a bare `key`, or `syncToken`/`incidentKey`, is not) — is excluded via `selection.yaml`'s `fields.exclude`, or covered by a resolved `secret_fields` decision whose choices are expose and exclude (`graphos-factory-core decisions add . --question … --choice … --resolved … --secret-field 'Type.field|disposition|reason'`, disposition expose or exclude) | a field this shape returning to every caller who can query the type is worth a second look before it ships; a warning, because the field's own name is the only evidence — the rule never inspects a value |

It is a warning, not an error, and inspects **names**, never values or the
spec's declared format: measured across the three pilots and 25 other
workspaces, zero response properties declare
`format: password`, so the rule does not read `format` at all: a response
field declared `format: password` under a harmless name is yours to catch. Only object-type fields are read:
`Query`/`Mutation`'s own "fields" are operation names, not response data, and
an `input` declaration's fields are arguments — so a create mutation's own
`password` argument never fires on its own, and fires only if a response type
echoes the same name back. Two measured false positives shaped the final
rule, recorded rather than silently avoided: an unqualified "any compound
ending in key" fired on PagerDuty's `incidentKey` (a deduplication key), and
an unqualified "any compound ending in token" fired on 40 of one ATS
vendor's list-response types' `syncToken` (a pagination cursor). Both now require the
word immediately before them to be credential-shaped when compound; a bare
`token` (and `secret`/`password`/`passcode`/`credential(s)`, bare or compound)
still fires unconditionally.

**No layer runs an OAuth flow.** Every layer here renders
`{{AUTH_EXPR}}` from one env var, so an OAuth configuration a workspace
carries is checked for structure only: report such a workspace as validated on its shared-credential path, with that
configuration unverified — never as validated end to end.

## What the conformance oracle could not judge

`graphos-factory-core validate` never reports a body it did not compare as a
pass. Its status says why, and the two causes are treated differently:

| Status | Meaning | Effect |
|---|---|---|
| `unchecked` | nothing to compare against: the spec documents no shape for that operation and status (an error body, an undocumented request body), or the stub has no JSON body (204, redirect) | reported with its reason; per-operation evidence says `unchecked`, not `n/a` |
| `unmatched` | the oracle could not even find the operation or read the body: a fixture or unit entry names a method + path no inventory operation has, or one several operations match equally that nothing declares (below), the suite is not readable YAML, a body is not JSON | `validate` exits 1 and the conformance layer fails |
| `waived` | an `unchecked` or `unmatched` body the engineer has accepted | counted separately; lint keeps the waiver honest |

A `fail` is never waived: `codify --waive --status fail` refuses. The body
contradicts the shape the document gives, so one of them is wrong. Fix the
case when the body is wrong. When the vendor's documentation or a live
response shows the document is wrong — a failure body the vendor documents
and the pinned copy does not describe, say — correct the pinned working copy
and record it with `codify --source`, citing the page. A waiver would leave
the document wrong for every other reader: lint's error-path rules, source
coverage and `selection draft` all read the inventory it builds.

An `unmatched` result is a test asserting a request the spec does not
describe. Fix the matcher (a wrong path), the reader (a base path it did not
strip — `validate` strips the spec's server paths and `template.yaml`'s
`BASE_URL.test_default` path from unit-suite URLs), or the spec: an endpoint
the vendor exposes but does not document is added through a pinned-source
patch (`codify --source`), which also makes the inventory and the
selection see it. Silence was the Mailchimp finding: a base URL with a path
left every unit body `unchecked` and the layer looked green.

**Which operation a body is judged against.** A stub's or unit entry's
request path is matched against every operation's template, and the most
specific wins (`/users/me` over `/users/{id}`). Equally specific templates —
every bare `/{id}` node of a Graph-style API — are settled by what the test
declares. A stub declares only through its own file name: the case it is
named after declares by its name (`<case>` being `snake(graphql.name)`, or
`<case>_minimal`) and by the root field its document
`tests/cases/<case>.graphql` selects — so a variant named for its own case
(`campaign_not_found.json` beside `campaign_not_found.graphql`) is judged
against the operation that case calls. `x-cases` counts only when it lists
the stub's own name, as `fixtures` writes a stub it shares with further
cases. A unit entry declares by its `target`:
`Query.<field_prefix>_<graphql.name>`, or for an entity the type an
`entity: true` entry's root field returns. Without a declaration the body is
`unmatched`, its reason naming the candidates; it is never judged against
whichever operation came first, which is how a Campaign body with a
malformed `daily_budget` used to pass against Ad's shape.

A stub tagged into a case for one of its **nested** requests
(`ad_campaign.json`, `x-cases: ["ad"]`, answering the Campaign fetch beneath
`meta_ad`) declares nothing: the root field the case selects is not the
operation that stub answers, and reading it that way judged a Campaign body
against Ad's shape, where its defect passed. On a tied path such a stub is
`unmatched`, as are a stub whose case document selects both tied fields and
one `fixtures` writes for an `unreachable` recording
(`unreachable_<sub>_<n>.json`, `x-cases: []`, rewritten under that name).
Waive them: `codify --waive tests/fixtures/mappings/<stub>.json --status
unmatched --reason R`. The `unmatched` reason says so.

**Waivers.** "This gap is fine; ignore it from now on" is recorded, never
implied. `graphos-factory-core codify --waive TARGET --status unchecked|unmatched
--reason R [--context TEXT] [--decision D-id] [--until TEXT] [--expires YYYY-MM-DD]` writes
a `waivers:` entry in `selection.yaml` and no decision: `reason` carries the
why, `context` the prose, and `--decision` only attaches a real decision;
TARGET is one body
(`tests/fixtures/mappings/<case>.json` or
`tests/<suite>.connector.yaml#<entry name>`) or an operation key (every such
body of that operation). It refuses a gap `validate` does not currently
report. `status` is part of the waiver, so accepting an undocumented 404
body never hides a later unmatched URL on the same fixture. Lint reports a
waiver that matches nothing any more (`waiver-unused` — the gap closed, or
the target is misspelled) or has
expired (`waiver-expired`). A waiver is the right answer for an error body
the vendor does not document and the fixture recorded live; it is never the
answer to a body the oracle *rejected* — that is a fix or a spec patch.

**The decision log's own rules.** `override-undecided` and
`waiver-undecided` are retired: an override's or waiver's `decision:` is
optional, and `reason` is the required field that carries the why. One rule
arrives, `decision-without-alternative` (a warning): a `decisions.json`
record with neither a `question` nor `choices` — what `decisions migrate
--split` leaves standing when a record kept an `editorial` omit but never
named its alternative. Give the call its question and choices: a record
is never edited in place, so re-record it with them (`decisions add`) and
`decisions supersede` the old one.

## When the conformance oracle disagrees with your fixture

It will, and that is the point: fixtures are written by the same agent that
wrote the schema. A `null is not allowed` finding means the spec says
non-nullable and you wrote null. Three legitimate outcomes, in order:

1. you have a recorded sample proving the API sends null → FACTORY PATCH
   the spec (`nullable: true`) with the sample as evidence;
2. you only suspect it → omit the key from the fixture (GraphQL yields null
   either way), keep the schema field nullable, and record an open question
   in `memory.md` for the first live run;
3. the fixture was simply wrong → fix the fixture.

Never loosen the oracle to make a body pass.

**When rover and the oracle disagree about an absent key.** `rover connector
test` fails a case whose payload lacks a selected key, while the oracle
(inferred from recordings) rejects `null` for a key the API never sends as
null — so a body the API returns *without* `error` cannot be represented
honestly in a unit payload. Resolution, in order: use the type's empty value
(`""`, `[]`) and say so in the suite header; if no honest value exists (a
refused request whose body omits the id), drop the unit entry and prove that
path at e2e and live, where the recorded body is used as-is.
