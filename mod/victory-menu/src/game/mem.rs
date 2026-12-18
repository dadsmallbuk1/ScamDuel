//! Reading and writing the title's memory: the title's x86-64 code runs
//! natively in this process, so its memory is ours. Reads and writes go
//! through `ReadProcessMemory`/`WriteProcessMemory` on this process so that
//! an address on a guarded or uncommitted page fails instead of faulting.

use windows_sys::Win32::Foundation::HANDLE;

unsafe extern "system" {
    fn GetCurrentProcess() -> HANDLE;
    fn ReadProcessMemory(
        process: HANDLE,
        address: usize,
        buffer: *mut u8,
        size: usize,
        read: *mut usize,
    ) -> i32;
    fn WriteProcessMemory(
        process: HANDLE,
        address: usize,
        buffer: *const u8,
        size: usize,
        written: *mut usize,
    ) -> i32;
}

/// Fills `out` from `address`; false when any part is not readable.
pub fn read(address: usize, out: &mut [u8]) -> bool {
    let mut got = 0usize;
    // SAFETY: a read of the own process into a buffer of `out.len()` bytes.
    let ok = unsafe {
        ReadProcessMemory(GetCurrentProcess(), address, out.as_mut_ptr(), out.len(), &mut got)
    };
    ok != 0 && got == out.len()
}

/// `len` bytes at `address`.
pub fn read_vec(address: usize, len: usize) -> Option<Vec<u8>> {
    let mut data = vec![0u8; len];
    read(address, &mut data).then_some(data)
}

/// The `u64` at `address`.
pub fn read_u64(address: usize) -> Option<u64> {
    let mut b = [0u8; 8];
    read(address, &mut b).then(|| u64::from_le_bytes(b))
}

/// The `u32` at `address`.
pub fn read_u32(address: usize) -> Option<u32> {
    let mut b = [0u8; 4];
    read(address, &mut b).then(|| u32::from_le_bytes(b))
}

/// Writes `data` at `address`; false when any part is not writable.
pub fn write(address: usize, data: &[u8]) -> bool {
    let mut put = 0usize;
    // SAFETY: a write into the own process from a buffer of `data.len()` bytes.
    let ok = unsafe {
        WriteProcessMemory(GetCurrentProcess(), address, data.as_ptr(), data.len(), &mut put)
    };
    ok != 0 && put == data.len()
}
