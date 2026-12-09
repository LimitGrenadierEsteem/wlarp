//! Per-thread descriptor recording diagnostics.

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Binds of a stage's tables (one per stage of a draw or dispatch),
/// and ticks in them.
pub(crate) const TABLES: usize = 0;
pub(crate) const TABLES_T: usize = 1;
/// Entries looked at in the title's own slots (`HostHeap::mirror` for
/// a draw), those made anew, buffer views among them, ticks making.
pub(crate) const LOOKED: usize = 2;
pub(crate) const MADE: usize = 3;
pub(crate) const MADE_BUFFERS: usize = 4;
pub(crate) const MADE_T: usize = 5;
/// Times the heap's lock was held by another thread, ticks blocked.
pub(crate) const LOCK_WAITS: usize = 6;
pub(crate) const LOCK_T: usize = 7;
/// Asks that a view's memory be readable (`crate::draw`, `readable`),
/// ticks.
pub(crate) const READABLE: usize = 8;
pub(crate) const READABLE_T: usize = 9;
/// The asks by what they found: a buffer view of a copy whose card
/// buffer is the layer's (its copy held, nothing else), a buffer view
/// with a refresh step recorded, a buffer view with no host copy, a
/// texture view, an unordered texture view, none of these (14 unused).
pub(crate) const BUFFER_OWNED: usize = 10;
pub(crate) const BUFFER_REFRESH: usize = 11;
pub(crate) const BUFFER_NONE: usize = 12;
pub(crate) const TEXTURE: usize = 13;
pub(crate) const TEXTURE_UNORDERED: usize = 15;
pub(crate) const OTHER: usize = 16;
/// Finds made for root shader resource views (with [`FINDS`]).
pub(crate) const FIND_ROOT_SRV: usize = 17;
/// Dynamic slots taken by the one-view tables of root UAVs.
pub(crate) const SLOTS_ROOT_UAVS: usize = 18;
/// Stage binds through lists (`crate::draw`, `table_lists`) and their
/// ticks; binds of stages that name table entries and read none through
/// lists; binds dropped (a table nothing described, no scratch memory,
/// no single slot).
pub(crate) const LIST_BINDS: usize = 19;
pub(crate) const LIST_T: usize = 20;
pub(crate) const LIST_NONE: usize = 21;
pub(crate) const LIST_DROPPED: usize = 22;
/// View tables bound at those binds.
pub(crate) const LIST_TABLES: usize = 23;
/// Entries built or walked again: a staged view's slot, a constant
/// view's place, another single slot, the null slot; and the staged
/// views of a view heap without the staged region (made at a single
/// slot).
pub(crate) const LIST_STAGED: usize = 24;
pub(crate) const LIST_CONSTANT: usize = 25;
pub(crate) const LIST_SINGLE: usize = 26;
pub(crate) const LIST_NULL: usize = 27;
pub(crate) const LIST_ELSEWHERE: usize = 28;
/// Single slots taken.
pub(crate) const LIST_SINGLES: usize = 29;
/// Host copies the bind path asked for by address (`crate::draw`'s
/// `Asker`): finds made, [`FIND_KINDS`] kinds from
/// here (a vertex buffer, an index buffer, a root constant view, a root
/// view's bias, a table's constant view, indirect arguments or count, a
/// table's buffer view resolved again: one or two finds; a buffer view
/// staged: its making's find).
pub(crate) const FINDS: usize = 30;
pub(crate) const FIND_KINDS: usize = 8;
/// Answers taken from a staged view's resolved copy, and from a draw
/// state's memo, in place of a find; and asks for bytes of the fed
/// heap, answered with its one copy ([`RESOLVED_FED`]).
pub(crate) const RESOLVED_STAGED: usize = 38;
pub(crate) const RESOLVED_MEMO: usize = 39;
/// The check: those answers compared with a find,
/// and those different: with no change told since the answer's stamp
/// that could account for it (a staged view's: none met its range; a
/// memo's: none at all), and after one.
pub(crate) const CHECK_COMPARED: usize = 40;
pub(crate) const CHECK_DIFFERENT: usize = 41;
pub(crate) const CHECK_DIFFERENT_TOLD: usize = 42;
/// Texture reads (`crate::draw`'s `readable`) whose host side was found
/// (asked once, or kept by their staged view); the check:
/// staged views' kept textures (`super::TextureUse`) compared with what
/// a use finds now, and those different; draws whose targets were noted
/// as used, and those that skipped the note (the list's last uses
/// unchanged); the check: textures of skipped notes
/// looked up in the list's last uses, and those last used otherwise.
/// Asks of `readable` answered by a staged view's kept texture, of any
/// kind ([`TEXTURE_KEPT`]).
pub(crate) const TEXTURE_RESOLVED: usize = 43;
pub(crate) const TEXTURE_CHECK_COMPARED: usize = 44;
pub(crate) const TEXTURE_CHECK_DIFFERENT: usize = 45;
pub(crate) const TARGETS_NOTED: usize = 46;
pub(crate) const TARGETS_SKIPPED: usize = 47;
pub(crate) const TARGETS_COMPARED: usize = 48;
pub(crate) const TARGETS_DIFFERENT: usize = 49;
/// Views at a bind (`crate::draw`'s `list_entry`, `Seen`; 50 to 52
/// unused): refresh steps asked by `readable`; host copies held by a
/// list (`HostList::hold_copy`,
/// every asker), first and again; the check: entries
/// named with no more work checked, and those whose refresh, copy hold
/// or open-lock note the list does not have.
pub(crate) const REFRESHES: usize = 53;
pub(crate) const COPIES_HELD: usize = 54;
pub(crate) const COPIES_HELD_AGAIN: usize = 55;
pub(crate) const REPEAT_COMPARED: usize = 56;
pub(crate) const REPEAT_DIFFERENT: usize = 57;
/// Staged entries by `crate::draw`'s `Sight`: answered by the kept
/// views' table, by a carried slot, by the fallback, made now; first
/// and later sights in a list.
pub(crate) const SIGHTS: usize = 58;
/// Tables' constant views (`crate::draw`'s `table_constants`): of those
/// read in the heap view by offset, the ones not on 256 bytes; those in
/// the fed heap that the heap view does not show (or off 16 bytes) and
/// that are not bound in its card buffer; filled into
/// the list's scratch memory at submission; raw views made at a single
/// slot (every one not read in the heap view).
pub(crate) const CONSTANTS_OFF_256: usize = 64;
pub(crate) const CONSTANTS_NOT_VIEWED: usize = 65;
pub(crate) const CONSTANTS_FILLED: usize = 66;
pub(crate) const CONSTANTS_MADE: usize = 67;
/// Tables' entries built whose record and the kind the layout names them
/// as do not agree on constants: named as constants with another view's
/// record (the stage reads that view's slot as a raw view of constants);
/// a constant view's record in the heap view named as another kind (the
/// stage reads the null slot).
pub(crate) const CONSTANTS_OTHER_RECORD: usize = 68;
pub(crate) const CONSTANTS_OTHER_KIND: usize = 69;
/// Tables' constant views with no address or no bytes (the title's
/// null constant view), read through a raw view that reads zeros.
pub(crate) const CONSTANTS_NULL: usize = 70;
/// `crate::draw`'s `readable` asked for a buffer view of a copy whose
/// card buffer is the layer's (a table's entry once per list and view,
/// standing while the list does; an unordered view whose writes are
/// declared, and a view outside a list, at every use): with the list's
/// hold of the copy new, and held already; of them, reads of a buffer
/// object's copy (a table's entry asked again after a write lock on an
/// object opens). Unordered views through a copy whose shader writes do
/// not stay (asked at every use), of any copy.
pub(crate) const OWNED_FIRST: usize = 71;
pub(crate) const OWNED_AGAIN: usize = 72;
pub(crate) const OWNED_OBJECT: usize = 73;
pub(crate) const UNORDERED_DECLARED: usize = 74;
pub(crate) const RESOLVED_FED: usize = 75;
pub(crate) const TEXTURE_KEPT: usize = 76;
const N: usize = 77;

static TOTAL: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
/// The fewest dynamic slots free after some were taken (`u64::MAX`:
/// none taken), since the last report.
static FEWEST_FREE: AtomicU64 = AtomicU64::new(u64::MAX);
thread_local! {
    static LOCAL: [Cell<u64>; N] = const { [const { Cell::new(0) }; N] };
}
/// A moment to measure ticks against.
static BASE: std::sync::OnceLock<(std::time::Instant, u64)> = std::sync::OnceLock::new();

/// The processor's tick count.
pub(crate) fn ticks() -> u64 {
    // SAFETY: reads the time stamp counter.
    #[allow(unused_unsafe)]
    unsafe {
        core::arch::x86_64::_rdtsc()
    }
}

pub(crate) fn add(what: usize, n: u64) {
    LOCAL.with(|l| l[what].set(l[what].get() + n));
}

/// `free` dynamic slots are left after some were taken.
pub(crate) fn free_left(free: u32) {
    FEWEST_FREE.fetch_min(u64::from(free), Relaxed);
}

/// A span of the thread's time: counted once and its ticks added when
/// dropped.
pub(crate) struct Span(usize, usize, u64);

pub(crate) fn span(count: usize, time: usize) -> Span {
    Span(count, time, ticks())
}

impl Drop for Span {
    fn drop(&mut self) {
        let t = ticks().wrapping_sub(self.2);
        add(self.0, 1);
        add(self.1, t);
        if self.0 == TABLES && LOCAL.with(|l| l[TABLES].get()) >= 256 {
            flush();
        }
    }
}

/// The thread's counts into the totals.
fn flush() {
    BASE.get_or_init(|| (std::time::Instant::now(), ticks()));
    LOCAL.with(|l| {
        for (cell, total) in l.iter().zip(&TOTAL) {
            let n = cell.replace(0);
            if n != 0 {
                total.fetch_add(n, Relaxed);
            }
        }
    });
}

/// The lines, per frame.
pub(crate) fn line(frames: f64) {
    let v: Vec<f64> = TOTAL.iter().map(|c| c.swap(0, Relaxed) as f64 / frames).collect();
    // Milliseconds per tick, from the ticks since the first flush.
    let per_tick = BASE.get().map_or(0.0, |(at, t)| {
        let ticks = ticks().wrapping_sub(*t).max(1) as f64;
        at.elapsed().as_secs_f64() * 1e3 / ticks
    });
    let ms = |i: usize| v[i] * per_tick;
    tracing::debug!(
        "  views for draws per frame, all recording threads: {:.0} binds' tables {:.1} ms; {:.0} entries looked at in the title's slots, {:.0} of them made anew ({:.0} buffer views, {:.1} ms), {:.0} waits for the heap's lock {:.1} ms; {:.0} asks that a view's memory be readable {:.1} ms: buffer views of memory the layer owns {:.0}, with a refresh step {:.0}, with no host copy {:.0}, texture views {:.0}, unordered texture views {:.0}, others {:.0}",
        v[TABLES],
        ms(TABLES_T),
        v[LOOKED],
        v[MADE],
        v[MADE_BUFFERS],
        ms(MADE_T),
        v[LOCK_WAITS],
        ms(LOCK_T),
        v[READABLE],
        ms(READABLE_T),
        v[BUFFER_OWNED],
        v[BUFFER_REFRESH],
        v[BUFFER_NONE],
        v[TEXTURE],
        v[TEXTURE_UNORDERED],
        v[OTHER],
    );
    tracing::debug!(
        "  texture reads on the bind path per frame: {:.0} with their host side found; {:.0} asks answered by a \
         staged view's kept texture; check: {:.0} kept textures \
         compared with what a use finds now, {:.1} different; targets noted as used at {:.0} draws, not at {:.0} \
         (their list's last uses unchanged); check: {:.0} compared, {:.1} different",
        v[TEXTURE_RESOLVED],
        v[TEXTURE_KEPT],
        v[TEXTURE_CHECK_COMPARED],
        v[TEXTURE_CHECK_DIFFERENT],
        v[TARGETS_NOTED],
        v[TARGETS_SKIPPED],
        v[TARGETS_COMPARED],
        v[TARGETS_DIFFERENT],
    );
    let fewest = match FEWEST_FREE.swap(u64::MAX, Relaxed) {
        u64::MAX => "none were taken".to_owned(),
        free => format!("the fewest free were {free}"),
    };
    tracing::debug!(
        "  dynamic slots taken per frame: {:.0} by the one-view tables of root UAVs; since the last report {fewest}",
        v[SLOTS_ROOT_UAVS],
    );
    tracing::debug!(
        "  descriptor tables as lists of view slots per frame: {:.0} stage binds through lists {:.1} ms, {:.0} binds of \
         stages that name table entries and read none through lists, {:.0} binds dropped (a table nothing described, \
         no scratch memory or single slot); {:.0} view tables bound at them; entries built or walked again: {:.0} \
         staged views, {:.0} constant views, {:.0} other single slots, {:.0} null ({:.0} staged views of a view heap \
         without the staged region); {:.0} single slots taken",
        v[LIST_BINDS],
        ms(LIST_T),
        v[LIST_NONE],
        v[LIST_DROPPED],
        v[LIST_TABLES],
        v[LIST_STAGED],
        v[LIST_CONSTANT],
        v[LIST_SINGLE],
        v[LIST_NULL],
        v[LIST_ELSEWHERE],
        v[LIST_SINGLES],
    );
    crate::tablefill::line(frames);
    tracing::debug!(
        "  tables' constant views per frame: {:.0} entries built or walked again; {:.0} with no address or no bytes, read as zeros; \
         {:.0} read by a raw view made at a single slot ({:.0} of them filled into scratch memory at submission, the \
         rest read in a copy on the card), the others in the heap view by offset, {:.0} of those not on 256 bytes; \
         {:.0} in the fed heap that the heap view does not show or off 16 bytes; entries named as constants with \
         another view's record {:.1}, constant views in the heap view named as another kind {:.1}",
        v[LIST_CONSTANT],
        v[CONSTANTS_NULL],
        v[CONSTANTS_MADE],
        v[CONSTANTS_FILLED],
        v[CONSTANTS_OFF_256],
        v[CONSTANTS_NOT_VIEWED],
        v[CONSTANTS_OTHER_RECORD],
        v[CONSTANTS_OTHER_KIND],
    );
    let finds = &v[FINDS..FINDS + FIND_KINDS];
    tracing::debug!(
        "  host copies by address on the bind path per frame: {:.0} answered by a staged view's resolved copy, {:.0} by \
         a draw state's memo, {:.0} by the fed heap's one copy; {:.0} asked of the copies' table (vertex buffers {:.0}, index \
         buffers {:.0}, root constant views {:.0}, root shader resource views {:.0}, root view biases {:.0}, tables' \
         constant views {:.0}, indirect \
         arguments and counts {:.0}, tables' buffer views resolved again {:.0} and buffer views staged {:.0}, one to \
         three finds each); check: {:.0} compared, {:.1} different with no change told \
         since the answer's stamp that meets it, {:.1} different after such a change",
        v[RESOLVED_STAGED],
        v[RESOLVED_MEMO],
        v[RESOLVED_FED],
        finds.iter().sum::<f64>() + v[FIND_ROOT_SRV],
        finds[0],
        finds[1],
        finds[2],
        v[FIND_ROOT_SRV],
        finds[3],
        finds[4],
        finds[5],
        finds[6],
        finds[7],
        v[CHECK_COMPARED],
        v[CHECK_DIFFERENT],
        v[CHECK_DIFFERENT_TOLD],
    );
    let sights = &v[SIGHTS..SIGHTS + 6];
    tracing::debug!(
        "  views at a bind per frame (staged entries of tables' lists): {:.0} answered by the kept views' table, {:.0} \
         by the slot their record carried, {:.0} by the fallback (the thread's views of per-frame memory made at a \
         bind, views of placed memory kept by address), {:.0} made now; {:.0} first sights in their list, {:.0} \
         repeat sights; refresh steps asked {:.0} (asked again after the list's refreshes are emptied); asks for a \
         buffer view of \
         memory the layer owns (a table's entry once per list and view) {:.0} with the list's hold of their copy \
         new, {:.0} with it held already, {:.0} of them reads of a buffer object's copy (a table's entry again \
         after a write lock on an object opens); {:.0} unordered views through a copy whose writes do not stay \
         (asked at every use); host copies held by lists (every asker) {:.0} first, \
         {:.0} again; check: {:.0} entries named with no more work compared, {:.1} \
         whose refresh, copy hold or open-lock note the list did not have",
        sights[0],
        sights[1],
        sights[2],
        sights[3],
        sights[4],
        sights[5],
        v[REFRESHES],
        v[OWNED_FIRST],
        v[OWNED_AGAIN],
        v[OWNED_OBJECT],
        v[UNORDERED_DECLARED],
        v[COPIES_HELD],
        v[COPIES_HELD_AGAIN],
        v[REPEAT_COMPARED],
        v[REPEAT_DIFFERENT],
    );
    let [highest, past] = super::DEVICE_WRITES.each_ref().map(|c| c.load(Relaxed));
    tracing::debug!(
        "  title slots device calls wrote, since the start: the highest {} (the host's title slots end at {}), {past} writes at or past that end",
        highest.saturating_sub(1),
        larp_shader::emit::view_title_limit(),
    );
}
