# 21. Persistent, layered ids for the things in a game

Date: 2026-12-19

## Status

Proposed. Raised by a playtester in a note in the Runs view (run "Subject linked notes
testing run", 2026-12-19), while trying notes linked to entities: "persistent layered ids:
the content address of the source files, a per-instance id persistent between runs, the
per-run Entity id — with HashMaps at runtime to translate between them". Nothing here is
built.

Related: ADR 0019 (the overlay and recording, whose notes these ids would name), ADR 0020
(the dispatch the lookups would run on).

## Context

A note names things by Bevy `Entity` id: `about.entities[].entity`, the links in its text
(`[barrel](entity:4294966645)`), `picked`. An `Entity` is an index and a generation in one
run's allocator. The next run of the same build gives the same barrel another id as soon
as anything is spawned in a different order: a menu opened first, a crate dropped, an
asset that loaded a frame later. So today:

- A note is resolved when it is written: its sidecar rows (name, box, depth) are copied
  into it. Read later, it says what the thing *was* in that frame, never which thing it is
  in another run.
- Two notes from two runs about "the barrel on the ramp" can't be found together, and a
  replay of a run (same build, same input) can't point at the entity a note names except
  by the luck of identical allocation.
- An agent comparing runs matches by `Name`, which is often missing (most children: a
  gate's bars) and not unique (`crate` × 30).

## Proposal

Three layers, each a key the next one is derived from, and maps between them kept by the
running game:

1. **Source** — the content address of what the thing was made from: a hash of the asset
   file a scene, glTF or prefab was loaded from (and the build, for things spawned by
   code). Says whether two runs even *could* hold the same thing: a changed asset is a
   different source.
2. **Instance** — an id that is the same in every run that spawns the thing the same
   way: `hash(source, path in the source, ordinal)`. The path is the node path inside a
   scene/glTF (`ramp/crate_0`), or, for code-spawned entities, the `Name` path from the
   root plus a game-provided key; the ordinal tells apart the n-th spawn of the same
   thing under the same parent (the third dropped crate). Kept in a component
   (`InstanceId`), added by the harness when it can derive one and by a host hook
   (`instance_id(world, entity) -> Option<String>`, next to `describe_entity`) when it
   can't.
3. **Entity** — this run's id, as today.

At runtime a resource keeps `HashMap<InstanceId, Entity>` and its reverse, maintained by
observers on the component's add and remove, so either lookup is O(1) in a method.
Sidecar rows, note snapshots and `links` gain `instance` (and `source`) beside `entity`.
A new link form, `[barrel](thing:<instance>)`, resolves in whatever run reads it; the
existing `entity:` form stays for this run's ids. The Runs view could then mark, in any
capture, the thing a note from another run is about, and `read_notes` could say "this note
is about an entity that exists now: entity N".

## What has to be found out first

- **Determinism of the ordinal.** Under replay (the same input and frame times) spawn
  order repeats, so ordinals do. Across ordinary runs they don't: the third crate of one
  run is not the third of another. Instance ids for dynamic spawns are honest only within a
  replay family; static scene content is the useful case.
- **Where a content address comes from in Bevy 0.20.** The asset processor's meta files
  carry a hash for processed assets; unprocessed loads may need the harness to hash the
  bytes itself (once per asset, off the main thread). Scenes spawned from code have no
  file.
- **Cost.** One component and two map entries per entity is cheap; deriving paths for
  thousands of glTF nodes at spawn time needs measuring.
- **Collisions and stability rules**: which edits to a scene keep an instance id (moving a
  node? renaming it?), and whether a hash prefix is enough for a link a person reads.

## Consequences if adopted

- Notes, captures and recordings can be joined across runs of the same build: "every note
  about this crate", a note's thing shown in a replay, a bug's thing compared before and
  after a fix (same instance, different source = the asset changed).
- Agents get a stable handle that isn't a `Name` guess.
- Every row the harness writes grows by one or two fields; the `entity:` link and today's
  rows keep their meaning, so nothing written now becomes wrong.
