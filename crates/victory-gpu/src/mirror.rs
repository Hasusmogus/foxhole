//! Windows of the title's page pool in place, through a mirror
//! (`VICTORY_MIRROR=1`, off by default).
//!
//! What the title does: its allocators map 64 KiB physical pages one by
//! one into reservations (`XMemMapPhysicalPages`; about 95,000 views of one
//! page each in open-world play), so a range of its addresses shows pages
//! from all over a section, with addresses nothing is mapped at in
//! between. It binds such memory as root views, without a length.
//!
//! What the layer did with it: a host copy of the 4 MiB cell around each
//! ask (a window), brought up to date at every submission that names it:
//! the title's views guarded read-only block by block, the changed blocks
//! copied, each guard a protection change under the host's one lock for
//! all memory and a fault of the title's when it writes again. In
//! open-world play here that is four fifths of the time all refreshes of
//! copies take (`VICTORY_REFRESH_KINDS=1`).
//!
//! What is done here instead: the window's pages are mapped once more at
//! an address range of ours, in the order the title's range shows them (a
//! view of ours for each run of pages that follow one another in their
//! section; pages of a filler section where the title has nothing), and
//! that range is opened as one host heap
//! (`OpenExistingHeapFromAddress1`). The window is a buffer placed over
//! it ([`crate::shadow::Shadow`]'s in-place form): the card reads and
//! writes the title's own bytes. Nothing is copied, asked about or
//! guarded for it.
//!
//! When the title maps a page in a mirrored window, or is given private
//! memory there, the window is let go ([`changed`]) and the next ask opens
//! it anew: a heap holds the pages it was opened on, so the standing one
//! would go on showing what was there before. (A page the title unmaps
//! needs nothing: the mirror goes on showing a page the title no longer
//! reads there.) The range of ours is kept for that ([`SPARE`]): only the
//! views of the pages that changed are mapped anew ([`update`]), and a
//! second heap is opened on the same range while the first, which the
//! lists in flight still name, shows what it was opened on.
//!
//! In open-world play the title changes about 55 pages a frame, in two or
//! three of some 800 windows; those few are refreshed for under half a
//! millisecond a frame as copies, the windows it leaves alone for 18 to
//! 23 ms (`VICTORY_REMAP_COUNT=1`). So a window that is let go again and
//! again ([`STRIKES`] times, each within [`CALM`] frames of the one
//! before) gets a copy as before; one that is filled over a few frames and
//! then left alone (streaming) stays mirrored.
//! shortcut: the copy stays for as long as the window is in use, also
//! after [`REST`] frames: slots whose views were made on the copy would
//! not be brought up to date any more if a mirror took its place.
//!
//! What it takes for granted:
//! - The host opens a range made of many views as one heap. The card's
//!   driver under Proton does (the probe's mirror case,
//!   `VICTORY_INPLACE_PROBE=1`); a host that refuses is asked
//!   [`REFUSALS`] times and no more, and everything is as before.
//! - Holes of a mirrored window are filled only in ways the runtime tells
//!   of: the window must lie in placeholder reservations
//!   (`crate::watch::placeholder_reserved`).
//! - As for all title memory in place (`crate::inplace`, `crate::port`):
//!   the card reads the bytes when the submission runs, not when it was
//!   prepared, as the console's does; and steps of ours that read such
//!   memory on the CPU at submission read what the title's CPU wrote.
//!
//! Slots: a buffer view in a descriptor slot shows the buffer its window
//! had when the slot was made, and a view may span memory whose pages the
//! title maps later. So each heap of slots looks, before it is asked for
//! a slot, whether a mirror went since it last looked, and makes anew, at
//! once, the title slots that show its buffer
//! (`crate::descriptor::host::HostHeap::follow_mirrors`): from the window
//! as it is now. (Forgotten as made and left to the next draw or pass,
//! the slots draws read through tables kept the old view, which is not
//! the pass's to make, and shaders that pick them by index read the pages
//! the window had: one object or another with a wrong look in every run.)
//! The tables draws make afresh in slots of their own are a list's, and
//! show what the list found.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use windows_sys::Win32::System::Memory as mem;

use crate::inplace::{From, Placed};

const K64: usize = 64 << 10;

/// The most bytes of one mirror, and the filler section's size: a window's
/// 4 MiB cell.
const MOST: usize = 4 << 20;

/// A window let go in this many frames, each within [`CALM`] frames of the
/// one before, gets a copy for [`REST`] frames.
const STRIKES: u32 = 12;
const CALM: u64 = 30;
const REST: u64 = 600;

/// The host is asked this many times in vain, then no more.
const REFUSALS: u64 = 8;

/// `VICTORY_MIRROR`: `1` turns mirrors on; unset or anything else: off.
pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_MIRROR").is_ok_and(|v| v.trim() == "1"))
}

/// The most title memory mirrored at once, in bytes (`VICTORY_MIRROR_MB`,
/// 4096): a heap locks its pages into the PC's memory.
fn most() -> u64 {
    static MOST_BYTES: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *MOST_BYTES.get_or_init(|| std::env::var("VICTORY_MIRROR_MB").ok().and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(4096) << 20)
}

/// Ranges of ours alive, their bytes, their views; then since the start:
/// windows opened, their microseconds, views mapped for them; let go
/// because the memory changed; asks turned down because the window was
/// resting, not in placeholders or without a view, over [`most`], because
/// no views could be mapped, because the host refused; windows opened on
/// a range kept ([`update`]); microseconds of the views alone.
static STATS: [AtomicU64; 14] = [const { AtomicU64::new(0) }; 14];

/// Set once the host has refused [`REFUSALS`] times.
static REFUSED: AtomicBool = AtomicBool::new(false);

/// Set once a view could not be unmapped under a standing heap: ranges
/// are then made whole each time, and none is kept.
static NO_UPDATE: AtomicBool = AtomicBool::new(false);

/// By window start: the frame it was last let go at, how many times in a
/// row within [`CALM`] frames, and the frame until which it rests.
static CELLS: Mutex<Option<HashMap<u64, (u64, u32, u64)>>> = Mutex::new(None);

/// By window start: the range of the mirror that was let go there, and the
/// frame it was let go at. The next mirror of the window takes it
/// ([`update`]); one nothing took in [`REST`] frames goes ([`log`]).
#[allow(clippy::type_complexity)]
static SPARE: Mutex<Option<HashMap<u64, (u64, Arc<Views>)>>> = Mutex::new(None);

/// A run of a mirror's pages under one view: where it starts in the
/// range, its bytes, and what it shows (section 0: the filler).
#[derive(Clone, Copy)]
struct Run {
    at: usize,
    len: usize,
    section: usize,
    offset: u64,
}

/// A range of ours that shows a window's pages in the title's order.
struct Views {
    base: usize,
    bytes: usize,
    runs: Mutex<Vec<Run>>,
    /// A change of its views failed half way: not to be used again.
    broken: AtomicBool,
}

/// What a mirrored window holds of its range: the windows opened on it
/// one after the other share it, and its views go with the last.
pub(crate) struct Mirror(Arc<Views>);

// SAFETY: addresses of views of ours; nothing is read or written through
// them here.
unsafe impl Send for Views {}
// SAFETY: as above; the runs are behind their lock.
unsafe impl Sync for Views {}

impl Drop for Views {
    fn drop(&mut self) {
        // The heaps opened on the views went before (a copy's fields are
        // dropped in order, the mirror last); where a host still holds one
        // the unmapping fails and the range stays (address space only).
        let runs = self.runs.get_mut().unwrap_or_else(|e| e.into_inner());
        for run in runs.iter() {
            // SAFETY: a view of ours.
            unsafe { mem::UnmapViewOfFile(mem::MEMORY_MAPPED_VIEW_ADDRESS { Value: (self.base + run.at) as *mut c_void }) };
        }
        STATS[0].fetch_sub(1, Ordering::Relaxed);
        STATS[1].fetch_sub(self.bytes as u64, Ordering::Relaxed);
        STATS[2].fetch_sub(runs.len() as u64, Ordering::Relaxed);
    }
}

/// The section whose pages stand where the title has none: what the card
/// reads there is nothing the title has, and what it writes there goes
/// nowhere. 0 if none could be made.
fn filler() -> usize {
    static FILLER: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *FILLER.get_or_init(|| {
        // SAFETY: a section of our own, kept for good.
        unsafe {
            mem::CreateFileMappingW(
                windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE,
                std::ptr::null(),
                mem::PAGE_READWRITE | mem::SEC_COMMIT,
                0,
                MOST as u32,
                std::ptr::null(),
            ) as usize
        }
    })
}

/// The runs of `plan` (as `crate::inplace::mirror_plan` gives them) that
/// lie in `[from, to)` of the range, cut to it.
fn runs_of(plan: &[(usize, u64, usize)], from: usize, to: usize) -> Vec<Run> {
    let mut runs = Vec::new();
    let mut at = 0;
    for &(section, offset, len) in plan {
        let (start, end) = (at.max(from), (at + len).min(to));
        if start < end {
            let offset = if section == 0 { 0 } else { offset + (start - at) as u64 };
            runs.push(Run { at: start, len: end - start, section, offset });
        }
        at += len;
    }
    runs
}

/// Maps `runs`, which fill one placeholder of ours at `base`, a view
/// each. `Err` with how many got their view; the placeholder is then cut
/// before the run that failed (unless it is the last) and no further.
///
/// # Safety
/// `[base + first run, base + end of the last)` is one placeholder of ours.
unsafe fn map(base: usize, runs: &[Run]) -> Result<(), usize> {
    let filler = filler();
    // SAFETY: the caller's placeholder, cut run by run; each view replaces
    // one piece of it. The sections are the title's (the runtime keeps a
    // section's handle while a view of it is there) and the filler.
    unsafe {
        let process = windows_sys::Win32::System::Threading::GetCurrentProcess();
        for (i, run) in runs.iter().enumerate() {
            let at = (base + run.at) as *mut c_void;
            if i + 1 < runs.len() {
                mem::VirtualFree(at, run.len, mem::MEM_RELEASE | mem::MEM_PRESERVE_PLACEHOLDER);
            }
            let (from, offset) = if run.section == 0 { (filler, 0) } else { (run.section, run.offset) };
            let view = mem::MapViewOfFile3(from as _, process, at, offset, run.len, mem::MEM_REPLACE_PLACEHOLDER, mem::PAGE_READWRITE, std::ptr::null_mut(), 0);
            if view.Value.is_null() {
                return Err(i);
            }
        }
    }
    Ok(())
}

/// A range of its own that shows `plan`, one view a run.
fn build(plan: &[(usize, u64, usize)]) -> Option<Arc<Views>> {
    let bytes: usize = plan.iter().map(|run| run.2).sum();
    if filler() == 0 || bytes == 0 {
        return None;
    }
    let runs = runs_of(plan, 0, bytes);
    // SAFETY: a placeholder of ours, made here.
    unsafe {
        let process = windows_sys::Win32::System::Threading::GetCurrentProcess();
        let base = mem::VirtualAlloc2(process, std::ptr::null(), bytes, mem::MEM_RESERVE | mem::MEM_RESERVE_PLACEHOLDER, mem::PAGE_NOACCESS, std::ptr::null_mut(), 0) as usize;
        if base == 0 {
            return None;
        }
        if let Err(done) = map(base, &runs) {
            for run in &runs[..done] {
                mem::UnmapViewOfFile(mem::MEMORY_MAPPED_VIEW_ADDRESS { Value: (base + run.at) as *mut c_void });
            }
            // The piece that got no view, and what was not cut yet.
            mem::VirtualFree((base + runs[done].at) as *mut c_void, 0, mem::MEM_RELEASE);
            if done + 1 < runs.len() {
                mem::VirtualFree((base + runs[done + 1].at) as *mut c_void, 0, mem::MEM_RELEASE);
            }
            return None;
        }
        STATS[0].fetch_add(1, Ordering::Relaxed);
        STATS[1].fetch_add(bytes as u64, Ordering::Relaxed);
        STATS[2].fetch_add(runs.len() as u64, Ordering::Relaxed);
        STATS[5].fetch_add(runs.len() as u64, Ordering::Relaxed);
        Some(Arc::new(Views { base, bytes, runs: Mutex::new(runs), broken: AtomicBool::new(false) }))
    }
}

/// Makes `views`, a range kept from the window's last mirror, show
/// `plan`: each view under which a page changed is unmapped and its piece
/// mapped anew, the others stay. The heap opened on the range before
/// goes on showing what it was opened on. `false` if it could not be
/// done: the range is then left as it was, or marked broken.
fn update(views: &Views, plan: &[(usize, u64, usize)]) -> bool {
    if views.broken.load(Ordering::Relaxed) || plan.iter().map(|run| run.2).sum::<usize>() != views.bytes {
        return false;
    }
    // What each page shows: (section, offset), the filler's all alike.
    let page = |run: &Run, at: usize| if run.section == 0 { (0, 0) } else { (run.section, run.offset + (at - run.at) as u64) };
    let wanted: Vec<(usize, u64)> = runs_of(plan, 0, views.bytes).iter().flat_map(|run| (run.at..run.at + run.len).step_by(K64).map(|at| page(run, at))).collect();
    let mut runs = views.runs.lock().unwrap_or_else(|e| e.into_inner());
    let before = runs.clone();
    let mut now = Vec::with_capacity(before.len() + 4);
    let (mut changed, mut mapped) = (false, 0u64);
    // SAFETY: views of ours and the placeholders they leave.
    unsafe {
        let process = windows_sys::Win32::System::Threading::GetCurrentProcess();
        for run in &before {
            if (run.at..run.at + run.len).step_by(K64).all(|at| wanted[at / K64] == page(run, at)) {
                now.push(*run);
                continue;
            }
            let at = mem::MEMORY_MAPPED_VIEW_ADDRESS { Value: (views.base + run.at) as *mut c_void };
            if mem::UnmapViewOfFile2(process, at, mem::MEM_PRESERVE_PLACEHOLDER) == 0 {
                // A host that holds the views of a heap that stands.
                NO_UPDATE.store(true, Ordering::Relaxed);
                if changed {
                    views.broken.store(true, Ordering::Relaxed);
                }
                // (What was done so far is true of the range: kept.)
                now.extend(before.iter().filter(|other| other.at >= run.at));
                *runs = now;
                return false;
            }
            changed = true;
            let piece = runs_of(plan, run.at, run.at + run.len);
            if let Err(done) = map(views.base, &piece) {
                views.broken.store(true, Ordering::Relaxed);
                now.extend_from_slice(&piece[..done]);
                now.extend(before.iter().filter(|other| other.at > run.at));
                *runs = now;
                return false;
            }
            mapped += piece.len() as u64;
            now.extend(piece);
        }
    }
    STATS[2].fetch_add(now.len() as u64, Ordering::Relaxed);
    STATS[2].fetch_sub(before.len() as u64, Ordering::Relaxed);
    STATS[5].fetch_add(mapped, Ordering::Relaxed);
    *runs = now;
    true
}

/// Whether the window at `start` rests ([`REST`]).
fn resting(start: u64) -> bool {
    let cells = CELLS.lock().unwrap_or_else(|e| e.into_inner());
    cells.as_ref().and_then(|cells| cells.get(&start)).is_some_and(|cell| crate::frame::current() < cell.2)
}

/// The window `[start, start + len)` of title memory outside buffers in
/// place through a mirror, if mirrors are on, the window lies in view
/// memory the runtime told of and the host takes it. `None` leaves the
/// caller to make a copy, as before.
pub(crate) fn place_for(start: u64, len: u64) -> Option<(Placed, Mirror)> {
    if !on() || REFUSED.load(Ordering::Relaxed) || len == 0 || len > MOST as u64 || start % K64 as u64 != 0 || len % K64 as u64 != 0 {
        return None;
    }
    // (Taken whatever comes of it: a range the window does not use goes.)
    let spare = SPARE.lock().unwrap_or_else(|e| e.into_inner()).as_mut().and_then(|spare| spare.remove(&start)).map(|kept| kept.1);
    if resting(start) {
        STATS[7].fetch_add(1, Ordering::Relaxed);
        return None;
    }
    if STATS[1].load(Ordering::Relaxed) + len > most() + spare.as_ref().map_or(0, |views| views.bytes as u64) {
        STATS[9].fetch_add(1, Ordering::Relaxed);
        return None;
    }
    let host = crate::host::host()?;
    let started = std::time::Instant::now();
    // Counted before its pages are read: from here on a change of the
    // title's mappings looks for what is in place
    // (`crate::inplace::title_memory_freeing`), and waits for the table of
    // windows, which the caller holds.
    crate::inplace::counted(true, len);
    let made = (|| {
        let plan = if crate::watch::placeholder_reserved(start as usize, len as usize) { crate::inplace::mirror_plan(start as usize, len as usize) } else { None };
        let Some(plan) = plan else {
            STATS[8].fetch_add(1, Ordering::Relaxed);
            return None;
        };
        let kept = spare.filter(|views| update(views, &plan));
        let again = kept.is_some();
        let Some(views) = kept.or_else(|| build(&plan)) else {
            STATS[10].fetch_add(1, Ordering::Relaxed);
            return None;
        };
        STATS[13].fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
        let placed = crate::inplace::open(&host.device, From::Part(views.base, len as usize)).and_then(|heap| {
            let buffer = crate::inplace::place(&host.device, &heap, 0, len)?;
            // SAFETY: a live buffer.
            let gpu = unsafe { buffer.GetGPUVirtualAddress() };
            Ok(Placed { buffer, heap, gpu, bias: 0 })
        });
        match placed {
            Ok(placed) => {
                STATS[12].fetch_add(u64::from(again), Ordering::Relaxed);
                // Before a slot can show it.
                let (word, bit) = buffer_bit(windows::core::Interface::as_raw(&placed.buffer) as usize);
                BUFFERS[word].fetch_or(bit, Ordering::Relaxed);
                ANY.store(true, Ordering::Relaxed);
                Some((placed, Mirror(views)))
            }
            Err(e) => {
                let n = STATS[11].fetch_add(1, Ordering::Relaxed) + 1;
                if n >= REFUSALS {
                    REFUSED.store(true, Ordering::Relaxed);
                }
                tracing::warn!(
                    start = format_args!("{start:#x}"),
                    len,
                    again,
                    error = %e,
                    "a mirror of a window of title memory not opened by the host: a copy instead{}",
                    if n >= REFUSALS { " (the host is not asked again)" } else { "" }
                );
                None
            }
        }
    })();
    match &made {
        Some(_) => {
            let n = STATS[3].fetch_add(1, Ordering::Relaxed) + 1;
            STATS[4].fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
            if n <= 8 || n.is_power_of_two() {
                tracing::info!(
                    start = format_args!("{start:#x}"),
                    len,
                    us = started.elapsed().as_micros() as u64,
                    "a window of the title's page-mapped memory in place through a mirror (VICTORY_MIRROR=1): {n} so far"
                );
            }
        }
        None => crate::inplace::gone(true, len),
    }
    made
}

/// Title memory `[at, at + len)` shows something else from now on (a view
/// mapped, memory given to the title): mirrors over it are let go.
pub(crate) fn changed(at: usize, len: usize) {
    if !on() || STATS[0].load(Ordering::Relaxed) == 0 {
        return;
    }
    crate::shadow::in_place_let_go(at as u64, len as u64, true);
}

/// The buffers of the mirrors let go last (their interface pointers), each
/// with its number: what the heaps of slots look for
/// (`crate::descriptor::host::HostHeap::follow_mirrors`).
static GONE: Mutex<std::collections::VecDeque<(u64, usize)>> = Mutex::new(std::collections::VecDeque::new());

/// How many mirrors were let go so far.
static GONE_COUNT: AtomicU64 = AtomicU64::new(0);

/// Slots forgotten as made because they showed a mirror that went.
static FOLLOWED: AtomicU64 = AtomicU64::new(0);

/// The buffers of all mirrors made so far, as a filter over their
/// interface pointers (a bit each, by a hash; never cleared): a heap of
/// slots asks it of every resource a title slot comes to show, and lists
/// the slots of those that may be a mirror's
/// (`crate::descriptor::host::HostHeap::on_mirrors`), so that it finds
/// them without a look over a million slots when the mirror goes. A
/// pointer taken for a mirror's that is none costs a list entry.
static BUFFERS: [AtomicU64; 1 << 14] = [const { AtomicU64::new(0) }; 1 << 14];

/// Whether any mirror was made: [`BUFFERS`] is empty until then.
static ANY: AtomicBool = AtomicBool::new(false);

fn buffer_bit(raw: usize) -> (usize, u64) {
    let hash = ((raw as u64) >> 4).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 44;
    ((hash >> 6) as usize, 1 << (hash & 63))
}

/// Whether `raw` may be the buffer of a mirror ([`BUFFERS`]).
pub(crate) fn may_be_buffer(raw: usize) -> bool {
    if !ANY.load(Ordering::Relaxed) {
        return false;
    }
    let (word, bit) = buffer_bit(raw);
    BUFFERS[word].load(Ordering::Relaxed) & bit != 0
}

/// How many mirrors were let go so far.
pub(crate) fn gone_count() -> u64 {
    GONE_COUNT.load(Ordering::Acquire)
}

/// The buffers of the mirrors let go after the first `seen`; `None` if
/// the list no longer reaches back that far.
pub(crate) fn gone_since(seen: u64) -> Option<Vec<usize>> {
    let gone = GONE.lock().unwrap_or_else(|e| e.into_inner());
    let reaches = gone.front().map_or(GONE_COUNT.load(Ordering::Acquire), |first| first.0 - 1);
    (reaches <= seen).then(|| gone.iter().filter(|entry| entry.0 > seen).map(|entry| entry.1).collect())
}

/// Looks of heaps of slots for mirrors that went, and their time, ns.
static FOLLOWS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// A heap of slots made `slots` anew for mirrors that went, in a look
/// over its title slots that took `ns`.
pub(crate) fn slots_followed(slots: u64, ns: u64) {
    FOLLOWED.fetch_add(slots, Ordering::Relaxed);
    FOLLOWS[0].fetch_add(1, Ordering::Relaxed);
    FOLLOWS[1].fetch_add(ns, Ordering::Relaxed);
}

/// The mirrored window at `start` was let go because its memory changed;
/// `buffer` is its buffer's interface pointer, `mirror` its range, which
/// the window's next mirror takes.
pub(crate) fn let_go(start: u64, buffer: usize, mirror: &Mirror) {
    let frame = crate::frame::current();
    {
        /// The most kept; a heap that looks later than that takes all.
        const MOST_GONE: usize = 4096;
        let mut gone = GONE.lock().unwrap_or_else(|e| e.into_inner());
        if gone.len() >= MOST_GONE {
            gone.pop_front();
        }
        // (Counted under the lock: the list and the count agree.)
        let n = GONE_COUNT.load(Ordering::Acquire) + 1;
        gone.push_back((n, buffer));
        GONE_COUNT.store(n, Ordering::Release);
    }
    if !NO_UPDATE.load(Ordering::Relaxed) {
        SPARE.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).insert(start, (frame, mirror.0.clone()));
    }
    STATS[6].fetch_add(1, Ordering::Relaxed);
    let mut cells = CELLS.lock().unwrap_or_else(|e| e.into_inner());
    let cell = cells.get_or_insert_with(HashMap::new).entry(start).or_insert((0, 0, 0));
    if cell.1 > 0 && frame == cell.0 {
        // Once a frame.
        return;
    }
    cell.1 = if cell.1 > 0 && frame <= cell.0 + CALM { cell.1 + 1 } else { 1 };
    cell.0 = frame;
    if cell.1 >= STRIKES {
        cell.2 = frame + REST;
    }
}

/// `VICTORY_MIRROR_CHECK=1` (a check, off by default; it only says): with
/// the mirrors' line, whether what the mirrors show is what the title has,
/// as far as the CPU can tell, and who still holds the buffers of mirrors
/// that went.
pub(crate) fn check_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| on() && std::env::var("VICTORY_MIRROR_CHECK").is_ok_and(|v| v.trim() == "1"))
}

/// For [`check_on`]: the buffers of mirrors let go, each held once more
/// here, with the frame, the window's start and its copy.
#[allow(clippy::type_complexity)]
static WENT: Mutex<Vec<(u64, u64, std::sync::Weak<crate::shadow::Shadow>, windows::Win32::Graphics::Direct3D12::ID3D12Resource)>> = Mutex::new(Vec::new());

/// For [`check_on`]: a mirrored window was let go; `shadow` is its copy,
/// `buffer` its buffer.
pub(crate) fn check_went(start: u64, shadow: &Arc<crate::shadow::Shadow>, buffer: &windows::Win32::Graphics::Direct3D12::ID3D12Resource) {
    if check_on() {
        WENT.lock().unwrap_or_else(|e| e.into_inner()).push((crate::frame::current(), start, Arc::downgrade(shadow), buffer.clone()));
    }
}

/// For [`check_on`]: the most title slots, and slots of draws' tables, a
/// heap was found to show of the buffers of mirrors that went, since the
/// last line.
static SHOWN_GONE: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// For [`check_on`], after a heap followed the mirrors: what it still
/// shows of the buffers of mirrors that went.
pub(crate) fn check_heap(heap: &crate::descriptor::host::HostHeap) {
    if !check_on() {
        return;
    }
    let buffers: Vec<usize> = WENT.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|entry| windows::core::Interface::as_raw(&entry.3) as usize).collect();
    if buffers.is_empty() {
        return;
    }
    let (title, tables) = heap.showing(&buffers);
    SHOWN_GONE[0].fetch_max(title, Ordering::Relaxed);
    SHOWN_GONE[1].fetch_max(tables, Ordering::Relaxed);
}

/// For [`check_on`]: the lines of the check.
fn check() {
    let frame = crate::frame::current();
    // 1. Who holds the buffers of mirrors that went: their window's copy
    // (lists not yet reset, a pass's ranges), or something else alone (a
    // slot, a table).
    {
        let mut went = WENT.lock().unwrap_or_else(|e| e.into_inner());
        // (One reference is ours.)
        went.retain(|entry| crate::host::references(&entry.3) > 1);
        let old = |frames: u64| went.iter().filter(|entry| entry.0 + frames < frame).count();
        let orphans: Vec<_> = went.iter().filter(|entry| entry.2.strong_count() == 0).collect();
        let old_orphans = |frames: u64| orphans.iter().filter(|entry| entry.0 + frames < frame).count();
        let first: Vec<String> = {
            let mut by_age: Vec<_> = orphans.iter().collect();
            by_age.sort_by_key(|entry| entry.0);
            by_age.iter().take(6).map(|entry| format!("{:#x} went {} frames ago, {} references", entry.1, frame - entry.0, crate::host::references(&entry.3) - 1)).collect()
        };
        tracing::info!(
            "mirror check, buffers of mirrors that went: after a pass over the heap at most {} title slots showed one, and {} slots of draws' tables; {} still held ({} for over 8 frames, {} over 120); of them {} held though their window's copy is gone ({} over 8 frames, {} over 120): {}",
            SHOWN_GONE[0].swap(0, Ordering::Relaxed),
            SHOWN_GONE[1].swap(0, Ordering::Relaxed),
            went.len(),
            old(8),
            old(120),
            orphans.len(),
            old_orphans(8),
            old_orphans(120),
            first.join("; ")
        );
    }
    // 2. What each mirror shows against what the title's views show now,
    // by the runtime's telling; and 3. for some pages, the bytes.
    static TURN: AtomicU64 = AtomicU64::new(0);
    let turn = TURN.fetch_add(1, Ordering::Relaxed);
    let (mut windows, mut pages, mut same, mut missing, mut other, mut unmapped_since, mut no_plan) = (0u64, 0u64, 0u64, 0u64, 0u64, 0u64, 0u64);
    let (mut read, mut bytes_differ, mut untold, mut unreadable) = (0u64, 0u64, 0u64, 0u64);
    let mut said: Vec<String> = Vec::new();
    for (n, shadow) in crate::shadow::mirrored().iter().enumerate() {
        let Some(mirror) = shadow.mirror() else { continue };
        let (start, len) = shadow.span();
        windows += 1;
        let Some(plan) = crate::inplace::mirror_plan(start as usize, len as usize) else {
            no_plan += 1;
            continue;
        };
        let views = &mirror.0;
        let shown: Vec<(usize, u64)> = {
            let runs = views.runs.lock().unwrap_or_else(|e| e.into_inner());
            runs.iter().flat_map(|run| (run.at..run.at + run.len).step_by(K64).map(|at| if run.section == 0 { (0, 0) } else { (run.section, run.offset + (at - run.at) as u64) })).collect()
        };
        let wanted: Vec<(usize, u64)> = runs_of(&plan, 0, views.bytes).iter().flat_map(|run| (run.at..run.at + run.len).step_by(K64).map(|at| if run.section == 0 { (0, 0) } else { (run.section, run.offset + (at - run.at) as u64) })).collect();
        if shown.len() != wanted.len() || shadow.mirror_gone() {
            continue;
        }
        for (page, (shows, wants)) in shown.iter().zip(&wanted).enumerate() {
            pages += 1;
            let kind = match (shows, wants) {
                _ if shows == wants => {
                    same += 1;
                    0
                }
                ((0, _), _) => {
                    missing += 1;
                    1
                }
                (_, (0, _)) => {
                    unmapped_since += 1;
                    2
                }
                _ => {
                    other += 1;
                    3
                }
            };
            if matches!(kind, 1 | 3) && said.len() < 6 {
                said.push(format!("{:#x} page {page}: the mirror shows {shows:x?}, the title {wants:x?}", start));
            }
            // The bytes, of every 16th window in turn: what the title's
            // address holds against what our view of the page holds.
            if (n as u64 + turn) % 16 != 0 {
                continue;
            }
            let title = (start as usize + page * K64) as *const u8;
            let ours = (views.base + page * K64) as *const u8;
            for at in [0usize, 0x7fc0, 0xffc0] {
                let mut there = [0u8; 64];
                let readable = crate::host::read_into(title.wrapping_add(at), &mut there);
                // SAFETY: a view of ours, alive with the copy held here.
                let here = unsafe { std::slice::from_raw_parts(ours.add(at), 64) };
                match (readable, kind) {
                    (true, _) if wants.0 == 0 => {
                        untold += 1;
                        if said.len() < 12 {
                            said.push(format!("{:#x} page {page}: the title has memory there, no view is known", start));
                        }
                    }
                    (true, _) => {
                        read += 1;
                        if there != *here {
                            // Once more: the title may be writing it.
                            let mut again = [0u8; 64];
                            let _ = crate::host::read_into(title.wrapping_add(at), &mut again);
                            if again != *here {
                                bytes_differ += 1;
                                if said.len() < 12 {
                                    said.push(format!("{:#x} page {page}+{at:#x}: bytes differ (the mirror shows {shows:x?}, the title {wants:x?})", start));
                                }
                            }
                        }
                    }
                    (false, _) => unreadable += u64::from(wants.0 != 0),
                }
            }
        }
    }
    tracing::info!(
        "mirror check, what the mirrors show against the title's views: {windows} windows ({no_plan} with no views any more), {pages} pages: {same} the same, {missing} a filler where the title has a page, \
         {other} another page than the title's, {unmapped_since} a page the title unmapped since; bytes of some: {read} places read, {bytes_differ} differ, {untold} readable where no view is known, \
         {unreadable} not readable where a view is known: {}",
        said.join("; ")
    );
}


/// For the frame-rate line: what is mirrored and what it cost.
pub(crate) fn log(frames: f64) {
    if !on() {
        return;
    }
    static LAST: [AtomicU64; 9] = [const { AtomicU64::new(0) }; 9];
    let s: Vec<u64> = STATS.iter().map(|s| s.load(Ordering::Relaxed)).collect();
    let since = |i: usize, now: u64| (now - LAST[i].swap(now, Ordering::Relaxed)) as f64;
    let (made, us, views, gone) = (since(0, s[3]), since(1, s[4]), since(2, s[5]), since(3, s[6]));
    let (followed, again, us_views) = (since(4, FOLLOWED.load(Ordering::Relaxed)), since(5, s[12]), since(6, s[13]));
    let (follows, follow_ns) = (since(7, FOLLOWS[0].load(Ordering::Relaxed)), since(8, FOLLOWS[1].load(Ordering::Relaxed)));
    let frame = crate::frame::current();
    let resting = {
        let cells = CELLS.lock().unwrap_or_else(|e| e.into_inner());
        cells.as_ref().map_or(0, |cells| cells.values().filter(|cell| frame < cell.2).count())
    };
    // Ranges no window took again: gone with their views (dropped outside
    // the lock).
    let (idle, spare) = {
        let mut spare = SPARE.lock().unwrap_or_else(|e| e.into_inner());
        let spare = spare.get_or_insert_with(HashMap::new);
        let keys: Vec<u64> = spare.iter().filter(|(_, kept)| kept.0 + REST < frame).map(|(start, _)| *start).collect();
        let idle: Vec<_> = keys.iter().filter_map(|start| spare.remove(start)).collect();
        (idle, spare.len())
    };
    drop(idle);
    if check_on() {
        check();
    }
    tracing::info!(
        "mirrors (VICTORY_MIRROR=1): {} ranges of ours over page-mapped title memory ({} MB, {} views; no copy, no asking, no guard; {spare} of them wait for their window's next ask); \
         per frame: {:.2} windows opened ({:.2} on the range they had; {:.2} ms, of it {:.2} ms for {:.1} views), {:.2} let go because the title changed their pages \
         ({:.1} slots made again for them, in {:.2} looks over the heaps' slots, {:.2} ms); {resting} windows rest (copies, as before); since the start turned down: {} resting, {} not view memory in placeholders, \
         {} over VICTORY_MIRROR_MB, {} no views, {} by the host{}{}",
        s[0],
        s[1] >> 20,
        s[2],
        made / frames,
        again / frames,
        us / 1000.0 / frames,
        us_views / 1000.0 / frames,
        views / frames,
        gone / frames,
        followed / frames,
        follows / frames,
        follow_ns / 1e6 / frames,
        s[7],
        s[8],
        s[9],
        s[10],
        s[11],
        if REFUSED.load(Ordering::Relaxed) { " (not asked any more)" } else { "" },
        if NO_UPDATE.load(Ordering::Relaxed) { "; views cannot be changed under a heap here: ranges are made whole each time" } else { "" }
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A plan is cut to a piece of the range: each run keeps what its
    /// pages show.
    #[test]
    fn runs_of_a_plan_are_cut_to_a_piece() {
        let plan = [(7usize, 0x10_0000u64, 3 * K64), (0, 0, 2 * K64), (9, 0x4_0000, K64)];
        let all = runs_of(&plan, 0, 6 * K64);
        assert_eq!(all.iter().map(|r| (r.at / K64, r.len / K64, r.section, r.offset)).collect::<Vec<_>>(), [(0, 3, 7, 0x10_0000), (3, 2, 0, 0), (5, 1, 9, 0x4_0000)]);
        let piece = runs_of(&plan, K64, 4 * K64);
        assert_eq!(piece.iter().map(|r| (r.at / K64, r.len / K64, r.section, r.offset)).collect::<Vec<_>>(), [(1, 2, 7, 0x11_0000), (3, 1, 0, 0)]);
    }
}
