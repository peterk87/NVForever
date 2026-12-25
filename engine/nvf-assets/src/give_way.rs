//! Threads that work ahead give way to the threads a frame is made on.
//!
//! Reading files, decoding textures, compiling pipelines and writing a save run on threads
//! of their own and nobody waits for them within a frame. To the system they were the
//! equals of the main and the render thread, so on a processor with few cores a burst of
//! such work (a cell loading, an autosave) took turns with the frame: turns of some
//! milliseconds each [observed 2026-12-24: four cores, frames of 25 to 36 ms in which the
//! main thread worked for 5 to 8 and waited for the rest, just after a loading screen and
//! while cells came in; hypothesis: that these threads are what it waited for].
//!
//! [`give_way`], called on such a thread as it starts, asks for smaller turns for it: Linux
//! only, where each thread has a nice value of its own and raising it needs no right. A
//! thread that is alone on its core runs as fast as before. Threads that a frame waits for
//! (the compute pool, the physics step) must not call it.
//!
//! `NVF_GIVE_WAY=<n>` sets by how much ([`STEPS`]), 0 leaves the threads as they are.

/// How far the nice value is raised. [design: ten steps are about a tenth of the weight, so
/// a core shared with a frame's thread goes to that one nine parts in ten]
pub const STEPS: i32 = 10;

/// The steps asked for by `NVF_GIVE_WAY`, else [`STEPS`]; at most the scale's 19.
fn steps(aid: Option<&str>) -> i32 {
    aid.and_then(|v| v.trim().parse::<i32>().ok()).unwrap_or(STEPS).clamp(0, 19)
}

/// This thread's work is not waited for within a frame (module notes).
pub fn give_way() {
    let steps = steps(std::env::var("NVF_GIVE_WAY").ok().as_deref());
    if steps > 0 {
        raise_nice(steps);
    }
}

// The two calls of the C library, which std links anyway: no dependency for two numbers.
// `which` 0 is `PRIO_PROCESS`; with `who` 0 that is the calling thread on Linux
// (getpriority(2), "C library/kernel differences").
#[cfg(target_os = "linux")]
extern "C" {
    fn getpriority(which: std::ffi::c_int, who: std::ffi::c_uint) -> std::ffi::c_int;
    fn setpriority(which: std::ffi::c_int, who: std::ffi::c_uint, prio: std::ffi::c_int) -> std::ffi::c_int;
}

/// This thread's nice value.
#[cfg(target_os = "linux")]
fn nice() -> i32 {
    // SAFETY: takes and gives plain numbers. It cannot fail for the calling thread, so -1
    // is a nice value here.
    unsafe { getpriority(0, 0) }
}

/// Raises this thread's nice value by `steps`. A refusal changes nothing and is not an
/// error: the thread works as an equal then.
#[cfg(target_os = "linux")]
fn raise_nice(steps: i32) {
    // SAFETY: plain numbers.
    unsafe {
        setpriority(0, 0, (nice() + steps).min(19));
    }
}

/// Elsewhere the threads stay as they are.
#[cfg(not(target_os = "linux"))]
fn raise_nice(_steps: i32) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_steps_can_be_set_and_stay_on_the_scale() {
        assert_eq!(steps(None), STEPS);
        assert_eq!(steps(Some("0")), 0);
        assert_eq!(steps(Some(" 5 ")), 5);
        assert_eq!(steps(Some("99")), 19);
        assert_eq!(steps(Some("-3")), 0, "never ahead of a frame's threads");
        assert_eq!(steps(Some("x")), STEPS);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn only_the_thread_that_asks_gives_way() {
        let before = nice();
        let there = std::thread::spawn(move || {
            raise_nice(3);
            nice()
        });
        assert_eq!(there.join().unwrap(), (before + 3).min(19));
        assert_eq!(nice(), before);
    }
}
