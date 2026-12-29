# Compare a moving created reference’s pose once

[design] NVF_CREATED_POSE_ONCE=0 repeats the state lookup and comparison. The simulation accessors only mark existing entries touched. No body, sleep, wake, cell transfer or sinking check is skipped.
