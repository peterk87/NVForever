//! Desktop entry point; Android starts the same engine through NativeActivity.
//!
//! The process ends through [`nvforever::exit_now`], not the value [`nvforever::run`]
//! returns: on Linux the C runtime's exit path runs the driver's teardown, which faults on
//! NVIDIA after the summaries and, in a handoff, leaves the old run's window up with its
//! audio stream (#3065, #1825).
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

/// The commit this game is built from, after `NVF-BUILD-COMMIT=` (build.rs `commit_file`):
/// the smoke runner reads it out of the file, the first log line says it (#7894).
static COMMIT_STAMP: [u8; nvf_build::STAMP_LEN] = nvf_build::stamp_of(include_bytes!(env!("NVF_COMMIT_FILE")));

fn main() {
    nvforever::built_from(nvf_build::stamp_commit(std::hint::black_box(&COMMIT_STAMP)));
    let exit = nvforever::run();
    // The Linux game deliberately skips libc exit handlers for driver safety.
    // Training also needs LLVM's counters. Only the profile-generate build
    // links the writer, so leave every other exit path alone.
    #[cfg(all(target_os = "linux", nvf_pgo_gen))]
    {
        unsafe extern "C" {
            fn __llvm_profile_write_file() -> std::ffi::c_int;
        }
        // SAFETY: linked by -Cprofile-generate. Call once at normal shutdown.
        if unsafe { __llvm_profile_write_file() } != 0 {
            eprintln!("Could not write the LLVM training profile");
            nvforever::exit_now(bevy::app::AppExit::error());
        }
    }
    nvforever::exit_now(exit)
}
