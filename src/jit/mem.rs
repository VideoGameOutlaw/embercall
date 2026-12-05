//! Executable memory. Declares the few libc functions it needs itself.
//!
//! - x86-64 Linux and macOS: map read-write, copy, then `mprotect` to
//!   read-execute (never writable and executable at once).
//! - macOS on Apple Silicon: map with `MAP_JIT`, toggle the per-thread write
//!   protection with `pthread_jit_write_protect_np`, then invalidate the
//!   instruction cache with `sys_icache_invalidate`.
//! - Linux on AArch64: `mprotect` plus `__clear_cache`.

use std::ffi::c_void;

extern "C" {
    fn mmap(addr: *mut c_void, len: usize, prot: i32, flags: i32, fd: i32, off: i64) -> *mut c_void;
    fn munmap(addr: *mut c_void, len: usize) -> i32;
    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    fn mprotect(addr: *mut c_void, len: usize, prot: i32) -> i32;
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
extern "C" {
    fn pthread_jit_write_protect_np(enabled: i32);
    fn sys_icache_invalidate(start: *mut c_void, len: usize);
}

#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
extern "C" {
    fn __clear_cache(start: *mut c_void, end: *mut c_void);
}

const PROT_READ: i32 = 1;
const PROT_WRITE: i32 = 2;
const PROT_EXEC: i32 = 4;
const MAP_PRIVATE: i32 = 2;
#[cfg(target_os = "macos")]
const MAP_ANON: i32 = 0x1000;
#[cfg(not(target_os = "macos"))]
const MAP_ANON: i32 = 0x20;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
const MAP_JIT: i32 = 0x800;

pub struct ExecMem {
    ptr: *mut u8,
    len: usize,
}

impl ExecMem {
    /// Copies machine code into fresh executable pages.
    pub fn new(code: &[u8]) -> Result<ExecMem, String> {
        let len = code.len().div_ceil(16384).max(1) * 16384;
        // SAFETY: anonymous private mapping; the result is checked below.
        unsafe {
            #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
            let p = mmap(
                std::ptr::null_mut(),
                len,
                PROT_READ | PROT_WRITE | PROT_EXEC,
                MAP_PRIVATE | MAP_ANON | MAP_JIT,
                -1,
                0,
            );
            #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
            let p = mmap(
                std::ptr::null_mut(),
                len,
                PROT_READ | PROT_WRITE,
                MAP_PRIVATE | MAP_ANON,
                -1,
                0,
            );
            if p as isize == -1 || p.is_null() {
                return Err("mmap failed".into());
            }
            let ptr = p as *mut u8;
            #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
            {
                pthread_jit_write_protect_np(0);
                std::ptr::copy_nonoverlapping(code.as_ptr(), ptr, code.len());
                pthread_jit_write_protect_np(1);
                sys_icache_invalidate(p, code.len());
            }
            #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
            {
                std::ptr::copy_nonoverlapping(code.as_ptr(), ptr, code.len());
                if mprotect(p, len, PROT_READ | PROT_EXEC) != 0 {
                    munmap(p, len);
                    return Err("mprotect failed".into());
                }
                #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
                __clear_cache(p, ptr.add(code.len()) as *mut c_void);
            }
            Ok(ExecMem { ptr, len })
        }
    }

    pub fn ptr(&self) -> *const u8 {
        self.ptr
    }
}

impl Drop for ExecMem {
    fn drop(&mut self) {
        // SAFETY: unmaps exactly the region mapped in `new`.
        unsafe {
            munmap(self.ptr as *mut c_void, self.len);
        }
    }
}
