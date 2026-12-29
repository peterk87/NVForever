# Stop at the first visible line for the HUD visibility check

[design] The tile visibility query checks audibility, dialogue, wheel, forced lines and expanded text. It stops at the first visible line. Full subtitle lists still use the last text for a missing response. NVF_QUICK_SUBTITLES=0 restores full selection and timing.
