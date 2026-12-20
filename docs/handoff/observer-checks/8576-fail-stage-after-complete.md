# Does a Fail Quest stage set on a quest already completed turn it into a failed quest?

Priority: P2
Needs: any save and the console; the Honest Hearts add-on for the case itself (optional).
Spec: #8576; `crates/fnv-game/src/game.rs` `set_stage`; [scripts.md](../../spec-notes/scripts.md) §5.

What NVForever does now [hypothesis, #8576]: a Fail Quest stage set on a quest that was
completed (and not failed) when the call came leaves it completed, and no failure is told.
The case: when Crush the White Legs begins, NVDLC02MQ04's stage 10 sets the fail stage
(255) of each side quest the game still reports as running. Bighorners of the Eastern
Virgin (NVDLC02MS02) has no StopQuest on its complete stage (100), so once turned in it
still reports running and its fail stage is reached. A player says the turned-in quest
stays completed in the original [observed: their account]; ours used to fail it.

## Steps in the original

1. On any save, with a quest that allows it (VMS22 took stage 90, Complete Quest, then
   100, Fail Quest, and read `GetQuestCompleted` 1 after both, layer5-captures.md §5.3):
   `SetStage VMS22 90`, then `SetStage VMS22 100`.
2. After each, read `GetQuestRunning`, `GetQuestCompleted` and `GetStage` of the quest,
   and look at the Pip-Boy's quest list: is it listed as completed or as failed, and does
   a failed notice show at the second SetStage?
3. If the add-on is at hand, the case itself: `SetStage NVDLC02MS02 100`, then `SetStage
   NVDLC02MQ04 10`, and the same reads of NVDLC02MS02 (`GetStageDone NVDLC02MS02 255`
   tells whether the stage was set at all).
4. The other way round: a quest failed first (VMS16's 110), then its complete stage
   (100): is it still listed as failed? (Ours: yes.)
