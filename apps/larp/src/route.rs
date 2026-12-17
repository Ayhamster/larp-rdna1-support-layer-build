//! Ported from lobomfz/VIctory-xmem 8c4e663 (`crates/victory-loader/src/bench_route.rs` and the
//! route parts of `crates/victory-core/src/bench.rs`, GPL-3.0-or-later), which follows ViceHook
//! (MIT, see `THIRD-PARTY.md`). Added here: the `spots` route and the beacon's `route` field.
//!
//! World Controls (LARP_ROUTE=world) shares the checked script tick, but
//! stays in free roam and never runs the benchmark's setup or movement.
//!
//! The benchmark routes (`LARP_ROUTE=downtown|drive|spots`, see [`bench::Route`]): the player
//! is taken along a fixed route by the game's own script natives. Downtown aims to show every
//! run the same places; drive is experimental and its AI may choose different roads; spots
//! puts the player, frozen, at fixed places in turn and holds each one for a set time
//! (`LARP_ROUTE_SPOTS`), the beacon saying which spot is held and whether it is being
//! measured. Off, and nothing hooked, without the variable.
//!
//! The game's scripts call natives through handlers `void(NativeContext*)`,
//! arguments and results in 8-byte cells (an entity or a vector takes two).
//! The handlers used here are found by their offsets in build 1.0.2.1, and
//! each is checked to be the native expected: a handler opens with
//! `cmp dword [rcx+10h], 0` (the argument count) and a `js` to a cold block
//! that writes the native's 64-bit id with `mov r64, imm64`, which must be
//! the id asked for. As in ViceHook (MIT), whose approach this follows; see
//! `THIRD-PARTY.md`.
//!
//! The route runs on the game's script update path: PLAYER_PED_ID's handler
//! is hooked, as nearly every game script calls it every frame. Once per
//! game frame (GET_FRAME_COUNT changes), and always in the same game script
//! thread (GET_ID_OF_THIS_THREAD; elected as the one that calls on the most
//! frames, as many entity flags belong to the script thread that set them),
//! the route takes one step. Every native call goes through a guard with an
//! exception handler of its own: a fault in the game's code stops the route
//! with a log line; the game may already be left in an inconsistent state.
//!
//! Vehicles are made with the game's asynchronous create native, as
//! ViceHook's `spawn.cpp` does: the calling script program's token for the
//! vehicle create task type, the task held strongly until it is done, the
//! vehicle then taken out of it.

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use bench::{Route, RouteState};
use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::System::Diagnostics::Debug::{
    CONTEXT, EXCEPTION_RECORD, FlushInstructionCache, RtlUnwindEx,
};
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_RESERVE, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READWRITE, PAGE_GUARD,
    PAGE_NOACCESS, VirtualAlloc, VirtualProtect, VirtualQuery,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// The PE timestamp of game build 1.0.2.1 (Xbox Series), the only one the
/// offsets below are for.
const BUILD: u32 = 1_794_606_036;

/// A native: its id and its handler's offset in 1.0.2.1.
#[derive(Clone, Copy)]
struct Native {
    name: &'static str,
    id: u64,
    rva: usize,
}

macro_rules! natives {
    ($($konst:ident = $name:literal, $id:literal, $rva:literal;)*) => {
        $(const $konst: Native = Native { name: $name, id: $id, rva: $rva };)*
        const ALL: &[Native] = &[$($konst),*];
    };
}

natives! {
    PLAYER_PED_ID = "PLAYER_PED_ID", 0x6471_F11F_F69D_8A77, 0x450_4480;
    GET_FRAME_COUNT = "GET_FRAME_COUNT", 0x030E_FF3E_8820_56A7, 0x3E8_5700;
    GET_GAME_TIMER = "GET_GAME_TIMER", 0x582C_0998_B098_1713, 0x3E8_5810;
    GET_ID_OF_THIS_THREAD = "GET_ID_OF_THIS_THREAD", 0x9410_969F_AAAD_A3CB, 0x446_8FF0;
    GET_ENTITY_COORDS = "GET_ENTITY_COORDS", 0x6C66_0BB2_5792_A0F9, 0x3C0_9D00;
    SET_ENTITY_COORDS_NO_OFFSET = "SET_ENTITY_COORDS_NO_OFFSET", 0x53E2_5C7A_DC65_CCAE, 0x3C1_36D0;
    SET_ENTITY_HEADING = "SET_ENTITY_HEADING", 0xBA3B_9AE4_30D4_63F9, 0x3C1_3B80;
    SET_ENTITY_INVINCIBLE = "SET_ENTITY_INVINCIBLE", 0x3BD9_0347_5A3C_78C9, 0x3C1_4370;
    SET_ENTITY_COLLISION = "SET_ENTITY_COLLISION", 0xF6BA_C473_0990_7DF6, 0x3C1_34D0;
    FREEZE_ENTITY_POSITION = "FREEZE_ENTITY_POSITION", 0x294E_68AB_8261_0485, 0x3C0_8A00;
    GET_ENTITY_MODEL = "GET_ENTITY_MODEL", 0x6DEF_2C9A_2589_560C, 0x3C0_A460;
    GET_ENTITY_SPEED = "GET_ENTITY_SPEED", 0x5ACC_207E_0494_5AEF, 0x3C0_A900;
    DOES_ENTITY_EXIST = "DOES_ENTITY_EXIST", 0xD1F0_E988_2BD4_2914, 0x3C0_7510;
    GET_GROUND_Z = "GET_GROUND_Z_AND_NORMAL_FOR_3D_COORD", 0x9CE6_1954_D5D6_3565, 0x3E8_5910;
    SET_CAM_RELATIVE = "_0x19A22EB794602C16 (camera heading, pitch)", 0x19A2_2EB7_9460_2C16, 0x3CD_0020;
    SET_DRIVER_ABILITY = "SET_DRIVER_ABILITY", 0xFBD0_3A3C_4E6A_0057, 0x4BD_6770;
    GET_VEHICLE_PED_IS_USING = "GET_VEHICLE_PED_IS_USING", 0xE5D1_5782_9F6B_52FE, 0x4BF_5050;
    SET_PED_INTO_VEHICLE = "SET_PED_INTO_VEHICLE", 0x61E3_F9C2_08A4_F29D, 0x4BF_8EA0;
    TASK_VEHICLE_DRIVE_TO_COORD = "TASK_VEHICLE_DRIVE_TO_COORD", 0x9A62_8858_1D5D_55D0, 0x44C_9120;
    CREATE_VEHICLE = "VI_CREATE_VEHICLE_ASYNC", 0xE964_9529_58DE_F7B3, 0x4A8_0260;
    SET_CLOCK_TIME = "SET_CLOCK_TIME", 0x04D2_1127_C5AD_3A60, 0x3CD_69A0;
    PAUSE_CLOCK = "PAUSE_CLOCK", 0x6D40_C881_B2E5_A6F3, 0x3CD_53C0;
    SET_WEATHER_TYPE = "SET_WEATHER_TYPE", 0x01F6_A4A5_A6E8_B0E5, 0x3E9_20D0;
    REQUEST_COLLISION_AT_COORD = "REQUEST_COLLISION_AT_COORD", 0x9D5F_CC36_F5C8_DF0E, 0x446_9E80;
    SET_MAX_WANTED_LEVEL = "SET_MAX_WANTED_LEVEL", 0x11DC_91E6_D75B_42D3, 0x3E9_0B70;
    // The control gate's (ids and offsets from openrage's handler table, each checked in
    // 1.0.2.1's live image).
    PLAYER_ID = "PLAYER_ID", 0xBE0F_39BF_DF49_C015, 0x22D_3120;
    IS_PLAYER_CONTROL_ON = "IS_PLAYER_CONTROL_ON", 0xBF30_72E0_CFFA_E89E, 0x450_3000;
    IS_PLAYER_PLAYING = "IS_PLAYER_PLAYING", 0x9355_1A73_4004_CA67, 0x450_3310;
    IS_GAMEPLAY_CAM_RENDERING = "IS_GAMEPLAY_CAM_RENDERING", 0xB7CB_1BED_799F_158E, 0x3CD_4260;
    IS_SCREEN_FADED_IN = "IS_SCREEN_FADED_IN", 0x0430_B50D_C806_5BD9, 0x3CD_48C0;
    GET_IS_LOADING_SCREEN_ACTIVE = "GET_IS_LOADING_SCREEN_ACTIVE", 0x6F9A_64F3_8E2B_40A7, 0x3CC_E040;
    IS_PLAYER_SWITCH_IN_PROGRESS = "IS_PLAYER_SWITCH_IN_PROGRESS", 0xAD68_86E2_12DF_34E0, 0x445_FE00;
}

/// What the game's own scripts say about control, as bits: 1 openrage's IS_PLAYER_CONTROL_ON
/// (its handler in fact asks for an object of class 0xD5CBB7E8, an interaction: reported only),
/// 2 player playing (flickers in play: reported only), 4 the gameplay camera rendering (not a
/// cutscene's), 8 the screen faded in, 16 no loading screen, 32 no player switch. The gate
/// needs the last four ([`CONTROL_NEED`]).
const CONTROL_NEED: u8 = 4 | 8 | 16 | 32;
/// How long all six must hold before the gate opens.
const CONTROL_STABLE: Duration = Duration::from_secs(5);
/// (bits, since when they have all held). Times are [`gate_clock`]'s.
static CONTROL: Mutex<(u8, Option<Duration>)> = Mutex::new((0, None));

/// The gate's clock: real time, or under `LARP_FIXED_CLOCK` the title's virtual time in whole
/// main-loop iterations, so that the gate (and with it the control anchor) opens at the same
/// iteration every run (`larp_hle::modules::clock::elapsed`).
fn gate_clock() -> Duration {
    larp_hle::modules::clock::elapsed()
}

fn control_bits() -> Step<u8> {
    let truth = |n: Native, args: &[u64]| -> Step<bool> { Ok(call(n, args)?[0] & 0xff != 0) };
    let me = call(PLAYER_ID, &[])?[0] & 0xffff_ffff;
    let mut bits = 0;
    bits |= truth(IS_PLAYER_CONTROL_ON, &[me])? as u8;
    bits |= (truth(IS_PLAYER_PLAYING, &[me])? as u8) << 1;
    bits |= (truth(IS_GAMEPLAY_CAM_RENDERING, &[])? as u8) << 2;
    bits |= (truth(IS_SCREEN_FADED_IN, &[])? as u8) << 3;
    bits |= (!truth(GET_IS_LOADING_SCREEN_ACTIVE, &[])? as u8) << 4;
    bits |= (!truth(IS_PLAYER_SWITCH_IN_PROGRESS, &[])? as u8) << 5;
    Ok(bits)
}

/// Reads the gate (each script frame the route steps in) and keeps its state for the beacon.
fn update_control() -> Step<()> {
    let bits = control_bits()?;
    let mut c = CONTROL.lock().unwrap_or_else(|e| e.into_inner());
    if bits != c.0 {
        tracing::info!(bits = format!("{bits:#08b}"), "bench route: control state");
    }
    let now = gate_clock();
    c.1 = if bits & CONTROL_NEED == CONTROL_NEED { c.1.or(Some(now)) } else { None };
    c.0 = bits;
    let open = c.1.is_some_and(|t| now.saturating_sub(t) >= CONTROL_STABLE);
    drop(c);
    if open {
        // The moment a pad recording and its replay count from (the first opening only).
        larp_hle::modules::gameinput::input_anchor();
    }
    Ok(())
}

/// The player has been controllable (all six) for [`CONTROL_STABLE`].
fn controllable() -> bool {
    let c = CONTROL.lock().unwrap_or_else(|e| e.into_inner());
    c.1.is_some_and(|t| gate_clock().saturating_sub(t) >= CONTROL_STABLE)
}

fn control_json() -> String {
    let c = *CONTROL.lock().unwrap_or_else(|e| e.into_inner());
    format!(
        "{{\"bits\":{},\"ok\":{},\"for\":{:.1}}}",
        c.0,
        c.0 & CONTROL_NEED == CONTROL_NEED,
        c.1.map_or(0.0, |t| gate_clock().saturating_sub(t).as_secs_f32())
    )
}

/// PLAYER_PED_ID's handler's first 14 bytes (`push rsi; push rdi; push rbx;
/// sub rsp, 30h; cmp dword [rcx+10h], 0; mov rsi, rcx`), position
/// independent, replaced by the jump to [`player_ped_id`].
const PLAYER_PED_ID_PROLOGUE: [u8; 14] = [
    0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x30, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xce,
];

/// Spawning (1.0.2.1): the strong handle helpers `(holder, object)` and
/// `(holder)`, the vehicle create task type (its record hash), the model
/// key of the Dinka Blista, and how long a create may take.
const PIN: usize = 0x381_A110;
const UNPIN: usize = 0x205_D410;
const VEHICLE_TASK: u64 = 0xB160_382E_3F59_FF92;
const BLISTA: u64 = 0x2C2A_ED8C_DC20_8C27;
const SPAWN_WAIT: Duration = Duration::from_secs(30);

/// The script thread election (frames), as ViceHook's.
const ELECT_FRAMES: i64 = 60;
const LOST_FRAMES: i64 = 90;
/// How high the player is held over a route's start while its ground streams
/// in.
const HOLD_Z: f32 = 300.0;
/// The time constant of the flight's ground-follow smoothing, in seconds.
const GROUND_SMOOTH: f32 = 0.33;
/// From the player's first appearance to the route's start.
const SETTLE: Duration = Duration::from_secs(15);
/// The drive: a waypoint is reached within this many metres; a leg not
/// done in [`LEG_LIMIT`] stops the route, so its figures are not reported
/// as a completed route. The limit is well above the 31-155 s legs seen in
/// the experimental route, so normal traffic does not stop a run.
const REACHED_M: f32 = 40.0;
const LEG_LIMIT: Duration = Duration::from_secs(600);
/// The longest the drive's start waits for the ground to stream in.
const GROUND_WAIT: Duration = Duration::from_secs(60);

/// Whether a drive leg has run past its limit without reaching its goal.
fn leg_stalled(taken: Duration, dist: f32) -> bool {
    dist >= REACHED_M && taken > LEG_LIMIT
}

static BASE: AtomicUsize = AtomicUsize::new(0);
static TRAMPOLINE: AtomicUsize = AtomicUsize::new(0);
static TICKING: AtomicBool = AtomicBool::new(false);
/// Setup has begun to change the world (time, weather, invincibility,
/// position); a failure from here on is not a clean free-roam run.
static SETUP_BEGAN: AtomicBool = AtomicBool::new(false);
/// The route ended (stopped after a fault): the hook only passes calls on.
static DONE: AtomicBool = AtomicBool::new(false);
static LAST_FRAME: AtomicI64 = AtomicI64::new(-1);
static STATE: Mutex<Option<Driver>> = Mutex::new(None);
/// Where the last fault caught by the guard was.
static FAULT_AT: AtomicUsize = AtomicUsize::new(0);

/// Clears [`TICKING`] on every exit, including a Rust unwind out of the hook.
struct Ticking;

impl Drop for Ticking {
    fn drop(&mut self) {
        TICKING.store(false, Ordering::Release);
    }
}

// The guard: `larp_route_guard(f, a, b, out)` calls `f(a, b)`, stores its
// rax in `*out` and returns 0; an exception in `f` that nothing below
// handles reaches `larp_route_except`, which unwinds to the landing with
// the exception code in eax (what `__try`/`__except` does in C).
std::arch::global_asm!(
    ".globl larp_route_guard",
    ".globl victory_route_landing",
    ".def larp_route_guard",
    ".scl 2",
    ".type 32",
    ".endef",
    ".seh_proc larp_route_guard",
    "larp_route_guard:",
    "push rbx",
    ".seh_pushreg rbx",
    "sub rsp, 32",
    ".seh_stackalloc 32",
    ".seh_endprologue",
    ".seh_handler larp_route_except, @except",
    "mov rbx, r9",
    "mov rax, rcx",
    "mov rcx, rdx",
    "mov rdx, r8",
    "call rax",
    "mov qword ptr [rbx], rax",
    "xor eax, eax",
    "victory_route_landing:",
    "add rsp, 32",
    "pop rbx",
    "ret",
    ".seh_endproc",
);

unsafe extern "system" {
    fn larp_route_guard(f: usize, a: usize, b: usize, out: *mut u64) -> u32;
    fn victory_route_landing();
}

/// The guard's exception handler (an x64 language handler).
#[unsafe(no_mangle)]
unsafe extern "system" fn larp_route_except(
    record: *mut EXCEPTION_RECORD,
    frame: *mut core::ffi::c_void,
    context: *mut CONTEXT,
    _dispatcher: *mut core::ffi::c_void,
) -> i32 {
    // EXCEPTION_UNWINDING | EXCEPTION_EXIT_UNWIND | EXCEPTION_TARGET_UNWIND
    // | EXCEPTION_COLLIDED_UNWIND: an unwind passing through, not ours to take.
    const UNWIND: u32 = 0x66;
    // SAFETY: the system passes the exception being dispatched.
    let (flags, code, at) = unsafe {
        (
            (*record).ExceptionFlags,
            (*record).ExceptionCode as u32,
            (*record).ExceptionAddress as usize,
        )
    };
    if flags & UNWIND != 0 {
        return 1; // ExceptionContinueSearch
    }
    FAULT_AT.store(at, Ordering::Relaxed);
    // SAFETY: unwinds to the guard's own frame (`frame` is its establisher
    // frame) and resumes at its landing with the code as its result, as
    // `__C_specific_handler` does for `__except`. Does not return.
    unsafe {
        RtlUnwindEx(
            frame,
            victory_route_landing as *const core::ffi::c_void,
            record,
            code as usize as *const core::ffi::c_void,
            context,
            std::ptr::null(),
        );
    }
    1
}

/// A fault in a guarded call: the exception code.
#[derive(Clone, Copy, Debug)]
struct Fault(u32);

/// Calls `f(a, b)` under the guard.
///
/// # Safety
/// `f` is a function taking two integer arguments, callable here.
unsafe fn guarded(f: usize, a: usize, b: usize) -> Result<u64, Fault> {
    let mut out = 0u64;
    // SAFETY: forwarded from the caller; `out` lives across the call.
    match unsafe { larp_route_guard(f, a, b, &mut out) } {
        0 => Ok(out),
        code => Err(Fault(code)),
    }
}

/// What a native handler is given.
#[repr(C)]
struct NativeContext {
    args: *mut u64,
    ret: *mut u64,
    argc: i32,
    retc: i32,
}

/// The id the handler at `at` writes in its cold block, if it has the
/// usual shape.
///
/// # Safety
/// `at` and the 0x50 bytes after it are mapped code in the image of `size`
/// bytes at `base`; its cold block is checked separately before it is read.
unsafe fn handler_id(base: usize, size: usize, at: usize) -> Option<u64> {
    let image_end = base.checked_add(size)?;
    if at < base || at.checked_add(0x50)? > image_end {
        return None;
    }
    // SAFETY: as the caller promises, and checked above.
    let code = unsafe { std::slice::from_raw_parts(at as *const u8, 0x50) };
    let o = code
        .windows(4)
        .position(|w| w == [0x83, 0x79, 0x10, 0x00])?;
    let mut cold = None;
    for k in o + 4..(o + 16).min(code.len() - 6) {
        if code[k] == 0x78 {
            cold = Some(at as isize + k as isize + 2 + code[k + 1] as i8 as isize);
            break;
        }
        if code[k] == 0x0f && code[k + 1] == 0x88 {
            let rel = i32::from_le_bytes([code[k + 2], code[k + 3], code[k + 4], code[k + 5]]);
            cold = Some(at as isize + k as isize + 6 + rel as isize);
            break;
        }
    }
    let cold = cold? as usize;
    if cold < base || cold.checked_add(24)? > image_end {
        return None;
    }
    let mut block = [0u8; 24];
    if !read_bytes(cold as u64, &mut block) {
        return None;
    }
    (0..14)
        .find(|&k| matches!(block[k], 0x48 | 0x49) && (0xb8..=0xbf).contains(&block[k + 1]))
        .map(|k| {
            let mut id = [0u8; 8];
            id.copy_from_slice(&block[k + 2..k + 10]);
            u64::from_le_bytes(id)
        })
}

/// Calls a native: `args` its cells; the first result cells back.
fn call(n: Native, args: &[u64]) -> Result<[u64; 4], RouteError> {
    let base = BASE.load(Ordering::Relaxed);
    let handler = if n.id == PLAYER_PED_ID.id {
        TRAMPOLINE.load(Ordering::Relaxed)
    } else {
        base + n.rva
    };
    let mut cells = [0u64; 32];
    cells[..args.len()].copy_from_slice(args);
    let mut ret = [0u64; 16];
    let mut ctx = NativeContext {
        args: cells.as_mut_ptr(),
        ret: ret.as_mut_ptr(),
        argc: args.len() as i32,
        retc: 4,
    };
    // SAFETY: a handler checked at start to be this native's; the context
    // and its cells live across the call.
    unsafe { guarded(handler, &mut ctx as *mut NativeContext as usize, 0) }
        .map_err(|f| RouteError::Fault(n.name, f))?;
    Ok([ret[0], ret[1], ret[2], ret[3]])
}

/// Why a route stops.
#[derive(Debug)]
enum RouteError {
    Fault(&'static str, Fault),
    Failed(String),
}

impl std::fmt::Display for RouteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RouteError::Fault(name, Fault(code)) => write!(
                f,
                "{name} faulted (exception {code:#010x} at {:#x})",
                FAULT_AT.load(Ordering::Relaxed)
            ),
            RouteError::Failed(why) => f.write_str(why),
        }
    }
}

type Step<T> = Result<T, RouteError>;

/// A script entity reference (two cells); all zero is none.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
struct Entity([u64; 2]);

impl Entity {
    fn valid(self) -> bool {
        self.0 != [0, 0]
    }
}

fn f(v: f32) -> u64 {
    u64::from(v.to_bits())
}

fn int(v: i32) -> u64 {
    u64::from(v as u32)
}

fn flag(v: bool) -> u64 {
    u64::from(v)
}

/// A vector: x and y in the first cell, z in the second.
fn vector(x: f32, y: f32, z: f32) -> [u64; 2] {
    [f(x) | f(y) << 32, f(z)]
}

fn cells_of(parts: &[&[u64]]) -> Vec<u64> {
    parts.concat()
}

/// The game's one-at-a-time hash of a lower-case name.
const fn joaat(name: &[u8]) -> u32 {
    let mut h = 0u32;
    let mut i = 0;
    while i < name.len() {
        h = h.wrapping_add(name[i].to_ascii_lowercase() as u32);
        h = h.wrapping_add(h << 10);
        h ^= h >> 6;
        i += 1;
    }
    h = h.wrapping_add(h << 3);
    h ^= h >> 11;
    h.wrapping_add(h << 15)
}

fn player() -> Step<Entity> {
    let r = call(PLAYER_PED_ID, &[])?;
    Ok(Entity([r[0], r[1]]))
}

fn coords(e: Entity) -> Step<(f32, f32, f32)> {
    let r = call(GET_ENTITY_COORDS, &[e.0[0], e.0[1], 0])?;
    Ok((
        f32::from_bits(r[0] as u32),
        f32::from_bits((r[0] >> 32) as u32),
        f32::from_bits(r[1] as u32),
    ))
}

/// The ground's height under (x, y), once it has streamed in.
fn ground_z(x: f32, y: f32) -> Step<Option<f32>> {
    let mut z = 0f32;
    let mut normal = [0f32; 4];
    let v = vector(x, y, 1000.0);
    // The native writes through plain pointers (float*, vector*).
    let r = call(
        GET_GROUND_Z,
        &[
            v[0],
            v[1],
            &mut z as *mut f32 as u64,
            normal.as_mut_ptr() as u64,
        ],
    )?;
    Ok((r[0] & 0xff != 0).then_some(z))
}

fn set_invincible(e: Entity) -> Step<()> {
    call(SET_ENTITY_INVINCIBLE, &[e.0[0], e.0[1], flag(true)]).map(drop)
}

fn freeze(e: Entity, on: bool) -> Step<()> {
    call(FREEZE_ENTITY_POSITION, &[e.0[0], e.0[1], flag(on)]).map(drop)
}

fn teleport(e: Entity, x: f32, y: f32, z: f32) -> Step<()> {
    let v = vector(x, y, z);
    // The no-offset form is the one the flight moves with; `SET_ENTITY_COORDS`
    // left the player at its spawn point in the drive's start.
    call(
        SET_ENTITY_COORDS_NO_OFFSET,
        &cells_of(&[&e.0, &v, &[0, 0, 0, f(0.0)]]),
    )
    .map(drop)
}

fn vehicle_of(ped: Entity) -> Step<Entity> {
    let r = call(GET_VEHICLE_PED_IS_USING, &[ped.0[0], ped.0[1], 0])?;
    Ok(Entity([r[0], r[1]]))
}

fn seat(ped: Entity, vehicle: Entity) -> Step<()> {
    call(
        SET_PED_INTO_VEHICLE,
        &[ped.0[0], ped.0[1], vehicle.0[0], vehicle.0[1], int(-1)],
    )
    .map(drop)
}

fn sunny() -> Step<()> {
    // instant, and held until CLEAR_WEATHER_TYPE_PERSIST
    call(
        SET_WEATHER_TYPE,
        &[
            u64::from(joaat(b"sunny")),
            flag(true),
            flag(true),
            flag(false),
            f(0.0),
            flag(false),
            flag(false),
        ],
    )?;
    Ok(())
}

fn world_step() -> Step<()> {
    use larp_hle::world::{self, Command};
    let Some(action) = world::next(controllable()) else {
        return Ok(());
    };
    let valid = player()?.valid();
    if valid {
        match action {
            Command::Time(m) => {
                let minutes = i32::from(m % 1440);
                call(SET_CLOCK_TIME, &[int(minutes / 60), int(minutes % 60), int(0), flag(false)])?;
            }
            Command::Pause(hold) => {
                call(PAUSE_CLOCK, &[flag(hold), flag(false)])?;
            }
            Command::Sunny => sunny()?,
            // Handled on the weather update thread, only for a hold we observed.
            Command::Natural => (),
        }
    }
    world::finished(action, valid);
    Ok(())
}

/// Noon, the clock stopped, and clear (`sunny`) weather held, for the
/// same light on every run. SET_CLOCK_TIME and SET_WEATHER_TYPE are
/// behaviour-checked in the NativeDB; PAUSE_CLOCK is corroborated.
fn fix_time_and_weather() -> Step<()> {
    call(SET_CLOCK_TIME, &[int(12), int(0), int(0), flag(false)])?;
    call(PAUSE_CLOCK, &[flag(true), flag(false)])?;
    sunny()?;
    // No police: a chase (the flight and the spawned car can draw one) would
    // make every run different.
    call(SET_MAX_WANTED_LEVEL, &[int(0)])?;
    tracing::info!("bench route: time 12:00 (clock paused), weather sunny (held), no wanted level");
    Ok(())
}

// ---------------------------------------------------------------------------
// Spawning
// ---------------------------------------------------------------------------

/// Whether `len` bytes at `at` are committed, readable memory.
fn readable(at: u64, len: usize) -> bool {
    if at < 0x10000 || at.checked_add(len as u64).is_none() {
        return false;
    }
    let mut page = at & !0xfff;
    while page < at + len as u64 {
        // SAFETY: a plain struct, all zero is valid.
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: a query about an address; `info` is ours.
        let got = unsafe {
            VirtualQuery(
                page as *const _,
                &mut info,
                size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        if got == 0
            || info.State != MEM_COMMIT
            || info.Protect & (PAGE_GUARD | PAGE_NOACCESS) != 0
            || info.Protect & 0xee == 0
        {
            return false;
        }
        page += 0x1000;
    }
    true
}

/// A value of the game's memory, if readable.
fn read<T: Copy>(at: u64) -> Option<T> {
    // SAFETY: committed and readable (checked just before).
    readable(at, size_of::<T>()).then(|| unsafe { (at as *const T).read_unaligned() })
}

fn read_bytes(at: u64, out: &mut [u8]) -> bool {
    if !readable(at, out.len()) {
        return false;
    }
    // SAFETY: committed and readable (checked just before).
    unsafe { std::ptr::copy_nonoverlapping(at as *const u8, out.as_mut_ptr(), out.len()) };
    true
}

/// The game's TLS slot holding its per-thread block (found on a script
/// thread; -1 before).
static TLS_SLOT: AtomicI64 = AtomicI64::new(-1);

fn tls_array() -> u64 {
    let array: u64;
    // SAFETY: reads this thread's TLS array pointer from its TEB.
    unsafe { std::arch::asm!("mov {}, gs:[0x58]", out(reg) array, options(nostack, readonly)) };
    array
}

/// The game's TLS block of this thread: the slot whose block holds, at
/// +0x1478, a script context with its vtable in the game image (and one at
/// +0x1470), as ViceHook finds it.
fn game_block() -> Option<u64> {
    let array = tls_array();
    let slot = TLS_SLOT.load(Ordering::Relaxed);
    if slot >= 0 {
        return read::<u64>(array + slot as u64 * 8).filter(|b| *b != 0);
    }
    let base = BASE.load(Ordering::Relaxed) as u64;
    let size = image_size(base as usize)? as u64;
    for slot in 0..64u64 {
        let Some(block) = read::<u64>(array + slot * 8).filter(|b| *b != 0) else {
            continue;
        };
        let context = read::<u64>(block + 0x1478).filter(|c| *c != 0);
        let vtable = context.and_then(read::<u64>);
        let other = read::<u64>(block + 0x1470).filter(|c| *c != 0);
        if vtable.is_some_and(|v| v >= base && v < base + size) && other.is_some() {
            TLS_SLOT.store(slot as i64, Ordering::Relaxed);
            tracing::info!(slot, "bench route: the game's TLS block found");
            return Some(block);
        }
    }
    None
}

/// The calling script program: `[block + 0x1478]->vtbl[4]()`.
fn current_program() -> Step<u64> {
    let fail = || RouteError::Failed("no script program on this thread".into());
    let block = game_block().ok_or_else(fail)?;
    let context = read::<u64>(block + 0x1478)
        .filter(|c| *c != 0)
        .ok_or_else(fail)?;
    let get = read::<u64>(context)
        .and_then(|vt| read::<u64>(vt + 4 * 8))
        .ok_or_else(fail)?;
    // SAFETY: the context's own method, called with it, as the game's task
    // builder does.
    unsafe { guarded(get as usize, context as usize, 0) }
        .map_err(|f| RouteError::Fault("the script context", f))
}

/// The calling program's token for a task type: its type ranges are 24-byte
/// entries {module, ?, first token, end} at program +0x148 (count at
/// +0x144); a module's 136-byte type records are at [module + 0x30], the
/// type's hash at +0x10 of each.
fn token_for(type_hash: u64) -> Step<u32> {
    let program = current_program()?;
    let none = || RouteError::Failed("no vehicle task type in this script program".into());
    let table = read::<u64>(program + 0x148).ok_or_else(none)?;
    let count = read::<u32>(program + 0x144).ok_or_else(none)?;
    let mut records = vec![0u8; 136 * 4096];
    for i in 0..count.min(64) {
        let entry = table + u64::from(i) * 24;
        let (Some(module), Some(first), Some(end)) = (
            read::<u64>(entry),
            read::<u32>(entry + 16),
            read::<u32>(entry + 20),
        ) else {
            continue;
        };
        let Some(recs) = read::<u64>(module + 0x30) else {
            continue;
        };
        let mut at = first;
        while at < end {
            let n = (end - at).min(4096);
            let buf = &mut records[..n as usize * 136];
            if !read_bytes(recs + u64::from(at - first) * 136, buf) {
                break;
            }
            if let Some(k) = buf
                .chunks_exact(136)
                .position(|r| r[0x10..0x18] == type_hash.to_le_bytes())
            {
                return Ok(at + k as u32);
            }
            at += n;
        }
    }
    Err(none())
}

/// Where a strong handle points now (the GC moves objects): [block +
/// 0x1470] -> [+0x1610] + slot * [+0x161C], each slot `object | 1 << 56`.
fn resolve_strong(handle: u32) -> Option<u64> {
    let context = read::<u64>(game_block()? + 0x1470)?;
    let slots = read::<u64>(context + 0x1610)?;
    let stride = read::<u32>(context + 0x161c)?;
    let v = read::<u64>(slots + u64::from((handle >> 4) & 0xff_ffff) * u64::from(stride))?;
    Some(v & 0x00ff_ffff_ffff_ffff)
}

/// A vehicle being made: the create task, held strongly.
struct Spawning {
    /// The strong handle, if it is still ours to release.
    holder: Option<Box<[u64; 4]>>,
    since: Instant,
    /// The strong handle was released (or the task never got one).
    released: bool,
}

impl Drop for Spawning {
    fn drop(&mut self) {
        if !self.released {
            // A task still running stays held: releasing it corrupts the
            // heap, and the helper may still refer to the holder, so keep
            // both alive (a small leak) rather than free the box.
            if let Some(holder) = self.holder.take() {
                std::mem::forget(holder);
            }
        }
    }
}

/// Starts making a Blista at (x, y, z) facing `heading`.
fn spawn_blista(x: f32, y: f32, z: f32, heading: f32) -> Step<Spawning> {
    let token = token_for(VEHICLE_TASK)?;
    // The 96-byte block as the game's own calls fill it: model at +0x00, no
    // setup (-1) at +0x1C, position at +0x20, heading at +0x30, flags
    // 0x10100 at +0x38, -1.0f at +0x54; then the cancel token (0) and the
    // type token.
    let p = vector(x, y, z);
    let mut cells = [0u64; 14];
    cells[0] = BLISTA;
    cells[3] = 0xffff_ffff << 32;
    cells[4] = p[0];
    cells[5] = p[1];
    cells[6] = f(heading);
    cells[7] = 0x10100;
    cells[10] = 0xbf80_0000_0000_0000;
    cells[13] = u64::from(token);
    let task = call(CREATE_VEHICLE, &cells)?[0];
    let mut holder = Box::new([0u64; 4]);
    let base = BASE.load(Ordering::Relaxed);
    if !readable(task, 0x40) {
        return Err(RouteError::Failed(
            "the vehicle create native gave no task".into(),
        ));
    }
    // SAFETY: the game's strong-handle helper, with a holder of ours and
    // the task the create native returned.
    if let Err(f) = unsafe { guarded(base + PIN, holder.as_mut_ptr() as usize, task as usize) } {
        // The helper may have written a handle before it faulted; keep the
        // holder alive rather than free memory the game might still mean.
        std::mem::forget(holder);
        return Err(RouteError::Fault("holding the create task", f));
    }
    if holder[0] as u32 == 0 {
        return Err(RouteError::Failed(
            "the vehicle create task could not be held".into(),
        ));
    }
    Ok(Spawning {
        holder: Some(holder),
        since: Instant::now(),
        released: false,
    })
}

impl Spawning {
    /// The vehicle, once made. Task layout: status byte +0x12 (5 done),
    /// +0x20 error (0 when none), +0x28 the entity reference.
    fn poll(&mut self) -> Step<Option<Entity>> {
        let mut q = [0u64; 8];
        let done = self
            .holder
            .as_ref()
            .and_then(|holder| resolve_strong(holder[0] as u32))
            .is_some_and(|at| {
                // SAFETY: plain bytes; the array is ours.
                let bytes =
                    unsafe { std::slice::from_raw_parts_mut(q.as_mut_ptr().cast::<u8>(), 64) };
                read_bytes(at, bytes) && (q[2] >> 16) & 0xff == 5
            });
        if !done {
            if self.since.elapsed() > SPAWN_WAIT {
                return Err(RouteError::Failed(format!(
                    "the vehicle was not made in {} s",
                    SPAWN_WAIT.as_secs()
                )));
            }
            return Ok(None);
        }
        let base = BASE.load(Ordering::Relaxed);
        let Some(holder) = self.holder.as_mut() else {
            return Err(RouteError::Failed(
                "the vehicle create task lost its holder".into(),
            ));
        };
        // SAFETY: the game's release helper, with our holder; only once the
        // task is done (an early release corrupted the heap).
        unsafe { guarded(base + UNPIN, holder.as_mut_ptr() as usize, 0) }
            .map_err(|f| RouteError::Fault("releasing the create task", f))?;
        self.released = true;
        if q[4] != 0 {
            return Err(RouteError::Failed("the game refused the vehicle".into()));
        }
        let vehicle = Entity([q[5], q[6]]);
        if !vehicle.valid() {
            return Err(RouteError::Failed("the vehicle create gave none".into()));
        }
        Ok(Some(vehicle))
    }
}

// ---------------------------------------------------------------------------
// The routes
// ---------------------------------------------------------------------------

enum Phase {
    /// Until the player is in the world.
    WaitPlayer,
    /// The settling time after it.
    Settle(GameInstant),
    /// The route's first steps.
    Setup,
    /// downtown: the player held at the corner until the ground loads.
    FlyGround(Instant),
    /// downtown: the Blista being made at the corner.
    FlySpawn(Spawning),
    Fly(Flight),
    /// drive: the player held high over the start until the ground loads.
    DriveGround(Instant),
    /// drive: the Blista being made at the start (at the ground height given).
    DriveSpawn(Spawning, f32),
    Drive(Drive),
    /// spots: the player held high over spot `i` until its ground loads.
    SpotGround(usize, Instant),
    /// spots: on spot `i`'s ground, frozen; streaming and first-use work settle.
    SpotSettle(usize, GameInstant),
    /// spots: spot `i` held and measured.
    SpotHold(usize, GameInstant),
    /// spots: after spot `i`'s hold, the player free to walk ([`bench::spot_walk`]).
    SpotWalk(usize, GameInstant),
    Stopped,
}

struct Flight {
    mover: Entity,
    start: Instant,
    /// The last frame's time, for time-based ground smoothing.
    last: Instant,
    /// The smoothed ground height (none until first found).
    ground: Option<f32>,
    laps: u32,
}

struct Drive {
    car: Entity,
    model: u32,
    /// The ground height at the start, for the waypoints' height.
    ground: f32,
    /// The waypoint driven to.
    goal: usize,
    legs: u32,
    tasked: bool,
    leg_start: Instant,
    logged: Instant,
    reseats: u32,
    last_reseat: Option<Instant>,
}

impl Phase {
    /// Its name in the track ([`track`]), and the spot it is at.
    fn label(&self) -> (&'static str, Option<usize>) {
        match self {
            Phase::WaitPlayer => ("wait_player", None),
            Phase::Settle(_) => ("settle", None),
            Phase::Setup => ("setup", None),
            Phase::FlyGround(_) => ("fly_ground", None),
            Phase::FlySpawn(_) => ("fly_spawn", None),
            Phase::Fly(_) => ("fly", None),
            Phase::DriveGround(_) => ("drive_ground", None),
            Phase::DriveSpawn(..) => ("drive_spawn", None),
            Phase::Drive(_) => ("drive", None),
            Phase::SpotGround(i, _) => ("spot_ground", Some(*i)),
            Phase::SpotSettle(i, _) => ("spot_settle", Some(*i)),
            Phase::SpotHold(i, _) => ("spot_hold", Some(*i)),
            Phase::SpotWalk(i, _) => ("spot_walk", Some(*i)),
            Phase::Stopped => ("stopped", None),
        }
    }
}

struct Driver {
    route: Route,
    phase: Phase,
    /// The elected game script thread, and the frame it was last seen.
    chosen: Option<(i64, i64)>,
    election: Option<(i64, Vec<(i64, i64, i64)>)>,
    /// The route has started (the vehicle is ready and the route clock is on).
    started: bool,
    /// The elected thread ended after the route started.
    thread_lost: bool,
}

impl Driver {
    fn new(route: Route) -> Driver {
        Driver {
            route,
            phase: Phase::WaitPlayer,
            chosen: None,
            election: None,
            started: false,
            thread_lost: false,
        }
    }

    /// Whether `thread` is the one to step in, at `frame` (ViceHook's
    /// election: the thread calling on the most of 60 frames).
    fn elected(&mut self, frame: i64, thread: i64) -> bool {
        if let Some((id, seen)) = self.chosen {
            if thread == id {
                self.chosen = Some((id, frame));
                return true;
            }
            if frame - seen < LOST_FRAMES {
                return false;
            }
            if self.started || SETUP_BEGAN.load(Ordering::Relaxed) {
                self.thread_lost = true;
                return false;
            }
            tracing::info!(
                thread = id,
                "bench route: the game script thread stopped; electing another"
            );
            self.chosen = None;
        }
        let (start, seen) = self.election.get_or_insert_with(|| (frame, Vec::new()));
        match seen.iter_mut().find(|s| s.0 == thread) {
            Some(s) if s.2 != frame => {
                s.1 += 1;
                s.2 = frame;
            }
            Some(_) => {}
            None => seen.push((thread, 1, frame)),
        }
        if frame - *start < ELECT_FRAMES {
            return false;
        }
        let best = seen
            .iter()
            .max_by(|x, y| x.1.cmp(&y.1).then(y.0.cmp(&x.0)))
            .map(|s| (s.0, s.1));
        let span = frame - *start;
        let threads = seen.len();
        self.election = None;
        let Some((id, frames)) = best else {
            return false;
        };
        self.chosen = Some((id, frame));
        tracing::info!(
            thread = id,
            frames,
            of = span,
            threads,
            "bench route: runs in this game script thread"
        );
        id == thread
    }

    fn step(&mut self) -> Step<()> {
        update_control()?;
        let phase = std::mem::replace(&mut self.phase, Phase::Stopped);
        self.phase = match phase {
            Phase::WaitPlayer => {
                if self.route == Route::World {
                    world_step()?;
                    Phase::WaitPlayer
                } else if self.route == Route::Watch {
                    Phase::WaitPlayer
                } else if bench::go_given() && controllable() && player()?.valid() {
                    tracing::info!(
                        route = self.route.name(),
                        "bench route: the player is in the world; setup starts in {} s",
                        SETTLE.as_secs()
                    );
                    Phase::Settle(GameInstant::now())
                } else {
                    Phase::WaitPlayer
                }
            }
            Phase::Settle(since) if since.elapsed() < SETTLE => Phase::Settle(since),
            Phase::Settle(_) => Phase::Setup,
            Phase::Setup => self.setup()?,
            Phase::FlyGround(since) => {
                let (x, y) = bench::DOWNTOWN_CORNER;
                let v = vector(x, y, HOLD_Z - 200.0);
                call(REQUEST_COLLISION_AT_COORD, &[v[0], v[1]])?;
                match ground_z(x, y)? {
                    Some(z) => {
                        // The player beside the corner, the car on it.
                        let me = player()?;
                        teleport(me, x + 3.0, y, z + 1.0)?;
                        freeze(me, false)?;
                        Phase::FlySpawn(spawn_blista(x, y, z + 0.5, 0.0)?)
                    }
                    None if since.elapsed() > GROUND_WAIT => {
                        return Err(RouteError::Failed(format!(
                            "the ground at the corner did not load in {} s",
                            GROUND_WAIT.as_secs()
                        )));
                    }
                    None => Phase::FlyGround(since),
                }
            }
            Phase::FlySpawn(mut spawning) => {
                let me = player()?;
                match spawning.poll()? {
                    None => Phase::FlySpawn(spawning),
                    Some(car) => {
                        seat(me, car)?;
                        let flight = start_flight(car)?;
                        self.started = true;
                        Phase::Fly(flight)
                    }
                }
            }
            Phase::Fly(mut flight) => {
                flight.step()?;
                Phase::Fly(flight)
            }
            Phase::DriveGround(since) => {
                let (x, y) = bench::DRIVE_WAYPOINTS[0];
                let v = vector(x, y, HOLD_Z - 200.0);
                call(REQUEST_COLLISION_AT_COORD, &[v[0], v[1]])?;
                match ground_z(x, y)? {
                    Some(z) => {
                        // The player beside the start, the car on it.
                        let me = player()?;
                        teleport(me, x + 3.0, y, z + 1.0)?;
                        freeze(me, false)?;
                        let (nx, ny) = bench::DRIVE_WAYPOINTS[1];
                        let heading = bench::heading((x, y), (nx, ny));
                        Phase::DriveSpawn(spawn_blista(x, y, z + 0.5, heading)?, z)
                    }
                    None if since.elapsed() > GROUND_WAIT => {
                        return Err(RouteError::Failed(format!(
                            "the ground at the start did not load in {} s",
                            GROUND_WAIT.as_secs()
                        )));
                    }
                    None => Phase::DriveGround(since),
                }
            }
            Phase::DriveSpawn(mut spawning, ground) => match spawning.poll()? {
                None => Phase::DriveSpawn(spawning, ground),
                Some(car) => {
                    let me = player()?;
                    seat(me, car)?;
                    set_invincible(car)?;
                    let model = call(GET_ENTITY_MODEL, &[car.0[0], car.0[1]])?[0] as u32;
                    let (x, y) = bench::DRIVE_WAYPOINTS[0];
                    tracing::info!(
                        "bench route: drive: start at ({x:.0}, {y:.0}), a loop of {} waypoints, the game's AI driving with traffic",
                        bench::DRIVE_WAYPOINTS.len()
                    );
                    if !bench::try_start_route() {
                        return Err(RouteError::Failed(
                            "the benchmark route state changed before start".into(),
                        ));
                    }
                    self.started = true;
                    let now = Instant::now();
                    Phase::Drive(Drive {
                        car,
                        model,
                        ground,
                        goal: 1,
                        legs: 0,
                        tasked: false,
                        leg_start: now,
                        logged: now,
                        reseats: 0,
                        last_reseat: Some(now),
                    })
                }
            },
            Phase::Drive(mut drive) => {
                drive.step()?;
                Phase::Drive(drive)
            }
            Phase::SpotGround(i, since) => spot_ground(i, since)?,
            Phase::SpotSettle(i, since) => {
                hold_view(i)?;
                if since.elapsed() < bench::spot_settle() {
                    Phase::SpotSettle(i, since)
                } else {
                    if i == 0 && !self.started {
                        if !bench::try_start_route() {
                            return Err(RouteError::Failed(
                                "the benchmark route state changed before start".into(),
                            ));
                        }
                        self.started = true;
                    }
                    let spot = &bench::spots()[i];
                    tracing::info!("bench route: spots: holding {} for {} s", spot.name, spot.hold);
                    bench::set_stage(i, "hold");
                    Phase::SpotHold(i, GameInstant::now())
                }
            }
            Phase::SpotHold(i, since) => {
                hold_view(i)?;
                let spots = bench::spots();
                if since.elapsed().as_secs_f32() < spots[i].hold {
                    Phase::SpotHold(i, since)
                } else {
                    tracing::info!(
                        spot = spots[i].name,
                        game_s = since.elapsed().as_secs_f32(),
                        wall_s = since.wall.elapsed().as_secs_f32(),
                        "bench route: spots: hold done (game clock)"
                    );
                    if bench::spot_walk().is_some() {
                        freeze(player()?, false)?;
                        bench::set_stage(i, "walk");
                        tracing::info!("bench route: spots: {} walk", spots[i].name);
                        Phase::SpotWalk(i, GameInstant::now())
                    } else {
                        next_spot(i)?
                    }
                }
            }
            Phase::SpotWalk(i, since) => {
                if since.elapsed() < bench::spot_walk().unwrap_or_default() {
                    Phase::SpotWalk(i, since)
                } else {
                    next_spot(i)?
                }
            }
            Phase::Stopped => Phase::Stopped,
        };
        Ok(())
    }

    fn setup(&mut self) -> Step<Phase> {
        if matches!(self.route, Route::Watch | Route::World) {
            return Ok(Phase::WaitPlayer);
        }
        if bench::route_state() != RouteState::Pending {
            return Err(RouteError::Failed(
                "the benchmark route state changed before setup".into(),
            ));
        }
        SETUP_BEGAN.store(true, Ordering::Relaxed);
        fix_time_and_weather()?;
        let me = player()?;
        set_invincible(me)?;
        Ok(match self.route {
            Route::Downtown => {
                let (x, y) = bench::DOWNTOWN_CORNER;
                // Held at the corner while the area streams in; the collision
                // is asked for each frame until the ground is found.
                freeze(me, true)?;
                teleport(me, x, y, HOLD_Z)?;
                tracing::info!(
                    "bench route: downtown: waiting for the ground at ({x:.0}, {y:.0}) to load"
                );
                Phase::FlyGround(Instant::now())
            }
            Route::Drive => {
                let (x, y) = bench::DRIVE_WAYPOINTS[0];
                // Held over the start while the area streams in (from 800 m
                // up its collision never loaded); the collision is asked for
                // each frame until the ground is found.
                freeze(me, true)?;
                teleport(me, x, y, HOLD_Z)?;
                tracing::info!(
                    "bench route: drive: waiting for the ground at ({x:.0}, {y:.0}) to load"
                );
                Phase::DriveGround(Instant::now())
            }
            Route::Spots => go_to_spot(0)?,
            Route::Watch | Route::World => Phase::WaitPlayer,
        })
    }
}

/// spots: the player frozen high over spot `i` while its area streams in.
/// After spot `i`: the next, or the end.
fn next_spot(i: usize) -> Step<Phase> {
    let spots = bench::spots();
    if i + 1 < spots.len() || bench::spots_loop() {
        let next = (i + 1) % spots.len();
        if next == 0 {
            bench::count_lap();
        }
        go_to_spot(next)
    } else {
        bench::set_stage(i, "done");
        tracing::info!("bench route: spots: all {} held", spots.len());
        Ok(Phase::Stopped)
    }
}

fn go_to_spot(i: usize) -> Step<Phase> {
    let spot = &bench::spots()[i];
    let me = player()?;
    freeze(me, true)?;
    teleport(me, spot.x, spot.y, HOLD_Z)?;
    bench::set_stage(i, "loading");
    tracing::info!(
        "bench route: spots: {} ({:.0}, {:.0}): waiting for the ground to load",
        spot.name,
        spot.x,
        spot.y
    );
    Ok(Phase::SpotGround(i, Instant::now()))
}

/// spots: once spot `i`'s ground is found, the player stood on it (or at the
/// spot's own height), frozen, facing its heading.
fn spot_ground(i: usize, since: Instant) -> Step<Phase> {
    let spot = &bench::spots()[i];
    let v = vector(spot.x, spot.y, HOLD_Z - 200.0);
    call(REQUEST_COLLISION_AT_COORD, &[v[0], v[1]])?;
    let z = match (spot.z, ground_z(spot.x, spot.y)?) {
        (Some(z), _) => Some(z),
        (None, Some(g)) => Some(g + 1.0),
        (None, None) => None,
    };
    match z {
        Some(z) if spot.z.is_none() || since.elapsed() > Duration::from_secs(3) => {
            let me = player()?;
            teleport(me, spot.x, spot.y, z)?;
            call(SET_ENTITY_HEADING, &[me.0[0], me.0[1], f(spot.heading)])?;
            bench::set_stage(i, "settle");
            tracing::info!(
                "bench route: spots: {} at ({:.1}, {:.1}, {z:.1}) heading {:.0}; settling {} s",
                spot.name,
                spot.x,
                spot.y,
                spot.heading,
                bench::spot_settle().as_secs()
            );
            Ok(Phase::SpotSettle(i, GameInstant::now()))
        }
        Some(_) => Ok(Phase::SpotGround(i, since)),
        None if since.elapsed() > bench::ground_wait().unwrap_or(GROUND_WAIT) && bench::skip_no_ground() => {
            tracing::info!("bench route: spots: {} skipped: no ground", spot.name);
            bench::set_stage(i, "no_ground");
            next_spot(i)
        }
        None if since.elapsed() > bench::ground_wait().unwrap_or(GROUND_WAIT) => Err(RouteError::Failed(format!(
            "the ground at {} did not load in {} s",
            spot.name,
            bench::ground_wait().unwrap_or(GROUND_WAIT).as_secs()
        ))),
        None => Ok(Phase::SpotGround(i, since)),
    }
}

/// spots: the player kept on spot `i`, facing its heading, the camera behind
/// and level: the same view every frame.
fn hold_view(i: usize) -> Step<()> {
    let spot = &bench::spots()[i];
    let me = player()?;
    call(SET_ENTITY_HEADING, &[me.0[0], me.0[1], f(spot.heading)])?;
    call(SET_CAM_RELATIVE, &[f(0.0), f(spot.pitch)])?;
    Ok(())
}

/// The downtown flight's start: `mover` made invincible, without collision
/// and frozen in place; then moved each frame.
fn start_flight(mover: Entity) -> Step<Flight> {
    set_invincible(mover)?;
    call(
        SET_ENTITY_COLLISION,
        &[
            mover.0[0],
            mover.0[1],
            flag(false),
            flag(false),
            flag(false),
        ],
    )?;
    freeze(mover, true)?;
    if !bench::try_start_route() {
        return Err(RouteError::Failed(
            "the benchmark route state changed before start".into(),
        ));
    }
    let (x, y) = bench::DOWNTOWN_CORNER;
    tracing::info!(
        "bench route: downtown: start (corner {x:.0} {y:.0}, {:.0} m square, {:.0} m up, {:.0} m/s)",
        bench::DOWNTOWN_SIDE,
        bench::DOWNTOWN_UP,
        bench::DOWNTOWN_SPEED
    );
    let now = Instant::now();
    Ok(Flight {
        mover,
        start: now,
        last: now,
        ground: None,
        laps: 0,
    })
}

impl Flight {
    /// One frame of the flight, as ViceMenu's `flybench`.
    fn step(&mut self) -> Step<()> {
        let now = Instant::now();
        let t = self.start.elapsed().as_secs_f32();
        let dt = now.duration_since(self.last).as_secs_f32();
        self.last = now;
        let ((x, y), heading, laps) = bench::downtown_at(t);
        // Follow the ground, smoothed over time; the last height where it
        // has not streamed in yet.
        if let Some(g) = ground_z(x, y)? {
            let alpha = 1.0 - (-dt / GROUND_SMOOTH).exp();
            self.ground = Some(self.ground.map_or(g, |h| h + (g - h) * alpha));
        }
        let z = bench::downtown_height(self.ground);
        let p = vector(x, y, z);
        let e = self.mover;
        call(
            SET_ENTITY_COORDS_NO_OFFSET,
            &cells_of(&[&e.0, &p, &[0, 0, 0, f(0.0)]]),
        )?;
        call(SET_ENTITY_HEADING, &[e.0[0], e.0[1], f(heading)])?;
        call(SET_CAM_RELATIVE, &[f(bench::downtown_sweep(t)), f(-0.15)])?;
        if laps != self.laps {
            self.laps = laps;
            tracing::info!("bench route: downtown: lap {laps} at {t:.0} s");
        }
        Ok(())
    }
}

impl Drive {
    /// One frame of the drive, as ViceMenu's `stresstest`.
    fn step(&mut self) -> Step<()> {
        let now = Instant::now();
        let me = player()?;
        // The car the player is in (references to it need not compare
        // equal to the one the create gave).
        let car = vehicle_of(me)?;
        if !car.valid() {
            // (Also the first frames after being seated.)
            if self
                .last_reseat
                .is_some_and(|t| now.duration_since(t) < Duration::from_secs(2))
            {
                return Ok(());
            }
            let exists = call(DOES_ENTITY_EXIST, &[self.car.0[0], self.car.0[1]])?[0] & 0xff != 0;
            if !exists || self.reseats >= 10 {
                return Err(RouteError::Failed(
                    "the player is out of the route's car and cannot be put back".into(),
                ));
            }
            self.reseats += 1;
            self.last_reseat = Some(now);
            tracing::warn!(
                times = self.reseats,
                "bench route: drive: the player left the car; seated again"
            );
            seat(me, self.car)?;
            self.tasked = false;
            return Ok(());
        }
        let (gx, gy) = bench::DRIVE_WAYPOINTS[self.goal];
        if !self.tasked {
            set_invincible(car)?;
            call(SET_DRIVER_ABILITY, &[me.0[0], me.0[1], f(1.0)])?;
            // The waypoints are near the start's height (as `stresstest`
            // gives its own).
            let goal = vector(gx, gy, self.ground);
            call(
                TASK_VEHICLE_DRIVE_TO_COORD,
                &cells_of(&[
                    &me.0,
                    &car.0,
                    &goal,
                    &[
                        f(30.0),
                        int(1),
                        u64::from(self.model),
                        int(1_074_528_293),
                        f(25.0),
                        f(-1.0),
                    ],
                ]),
            )?;
            self.tasked = true;
        }
        let (x, y, _) = coords(car)?;
        let dist = ((x - gx).powi(2) + (y - gy).powi(2)).sqrt();
        let taken = now.duration_since(self.leg_start);
        if dist < REACHED_M {
            tracing::info!(
                "bench route: drive: leg {} to ({gx:.0}, {gy:.0}) reached in {:.0} s",
                self.legs,
                taken.as_secs_f32()
            );
            self.legs += 1;
            self.goal = (self.goal + 1) % bench::DRIVE_WAYPOINTS.len();
            if self
                .legs
                .is_multiple_of(bench::DRIVE_WAYPOINTS.len() as u32)
            {
                tracing::info!(
                    "bench route: drive: lap {} done",
                    self.legs / bench::DRIVE_WAYPOINTS.len() as u32
                );
            }
            self.leg_start = now;
            self.tasked = false;
        } else if leg_stalled(taken, dist) {
            return Err(RouteError::Failed(format!(
                "the drive's leg {} to ({gx:.0}, {gy:.0}) was not reached in {} s",
                self.legs,
                LEG_LIMIT.as_secs()
            )));
        }
        if now.duration_since(self.logged) > Duration::from_secs(30) {
            let speed = f32::from_bits(call(GET_ENTITY_SPEED, &[car.0[0], car.0[1]])?[0] as u32);
            tracing::info!(
                "bench route: drive: leg {}, {dist:.0} m to go, {:.0} km/h at ({x:.0}, {y:.0})",
                self.legs,
                speed * 3.6
            );
            self.logged = now;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// The tick
// ---------------------------------------------------------------------------

fn int_result(n: Native) -> Step<i64> {
    Ok(i64::from(call(n, &[])?[0] as u32 as i32))
}

/// The game's own clock (`GET_GAME_TIMER`, ms), read once a frame by [`tick`]; -1 until read.
static GAME_MS: AtomicI64 = AtomicI64::new(-1);

/// A moment on the game's clock ([`GAME_MS`]): the route's settles, holds and walks are
/// timed on it, not on the machine's, so they move with the game (and its story) whatever
/// the frame rate: a slow build's spot takes longer in seconds but as long in the game's
/// time. Loading waits stay on the machine's clock (`Instant`): streaming is real time.
#[derive(Clone, Copy, Debug)]
struct GameInstant {
    ms: i64,
    /// The machine's moment, for the logs.
    wall: Instant,
}

impl GameInstant {
    fn now() -> GameInstant {
        GameInstant { ms: GAME_MS.load(Ordering::Relaxed), wall: Instant::now() }
    }

    fn elapsed(self) -> Duration {
        Duration::from_millis((GAME_MS.load(Ordering::Relaxed) - self.ms).max(0) as u64)
    }
}

/// Once per game frame, in the elected script thread: one step of the route.
///
/// This runs on every PLAYER_ENTITY call, before the same-frame early-out, so
/// route runs include the two guarded frame/thread queries per call. Compare
/// route runs with route runs, not with free roam.
fn tick() {
    let frame = match int_result(GET_FRAME_COUNT) {
        Ok(f) => f,
        Err(e) => return stop(&e),
    };
    if frame == LAST_FRAME.load(Ordering::Relaxed) {
        return;
    }
    let thread = match int_result(GET_ID_OF_THIS_THREAD) {
        Ok(t) if t > 0 => t,
        Ok(_) => return,
        Err(e) => return stop(&e),
    };
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(driver) = state.as_mut() else {
        return;
    };
    let elected = driver.elected(frame, thread);
    if driver.thread_lost {
        driver.phase = Phase::Stopped;
        drop(state);
        stop(&RouteError::Failed(
            "the game script thread ended after the route started".into(),
        ));
        return;
    }
    if !elected {
        return;
    }
    LAST_FRAME.store(frame, Ordering::Relaxed);
    match int_result(GET_GAME_TIMER) {
        Ok(ms) => GAME_MS.store(ms, Ordering::Relaxed),
        Err(e) => {
            driver.phase = Phase::Stopped;
            drop(state);
            return stop(&e);
        }
    }
    track(frame, &driver.phase);
    if let Err(e) = driver.step() {
        driver.phase = Phase::Stopped;
        drop(state);
        stop(&e);
    }
}

/// The track (`LARP_ROUTE_TRACK`, a file): where the player is, a few times a second, as
/// `secs,frame,game_ms,phase,spot,x,y,z` lines; seconds from the track's first line, the game's frame
/// count and clock ([`GAME_MS`]), the route's phase and its spot (if any). It shows a run that left its route: the
/// story taking the player somewhere else, a fall, a teleport. `LARP_ROUTE_TRACK_MS`: the
/// spacing, default 250.
struct Track {
    out: std::io::BufWriter<std::fs::File>,
    start: Instant,
    last: Option<Instant>,
    every: Duration,
}

static TRACK: Mutex<Option<Option<Track>>> = Mutex::new(None);

fn track(frame: i64, phase: &Phase) {
    use std::io::Write;
    let mut slot = TRACK.lock().unwrap_or_else(|e| e.into_inner());
    let t = slot.get_or_insert_with(|| {
        let path = std::env::var("LARP_ROUTE_TRACK").ok().filter(|v| !v.trim().is_empty())?;
        let every = std::env::var("LARP_ROUTE_TRACK_MS").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(250);
        match std::fs::File::create(&path) {
            Ok(f) => {
                let mut out = std::io::BufWriter::new(f);
                let _ = writeln!(out, "secs,frame,game_ms,phase,spot,x,y,z");
                tracing::info!(path, every_ms = every, "bench route: track");
                Some(Track { out, start: Instant::now(), last: None, every: Duration::from_millis(every) })
            }
            Err(e) => {
                tracing::warn!(path, "bench route: track not written: {e}");
                None
            }
        }
    });
    let Some(t) = t.as_mut() else {
        return;
    };
    let now = Instant::now();
    if t.last.is_some_and(|l| now - l < t.every) {
        return;
    }
    t.last = Some(now);
    let Ok((x, y, z)) = player().and_then(|me| if me.valid() { coords(me) } else { Ok((f32::NAN, f32::NAN, f32::NAN)) }) else {
        return;
    };
    let (name, spot) = phase.label();
    let spot = spot.and_then(|i| bench::spots().get(i)).map_or("", |s| s.name.as_str());
    let _ = writeln!(
        t.out,
        "{:.3},{frame},{},{name},{spot},{x:.2},{y:.2},{z:.2}",
        (now - t.start).as_secs_f64(),
        GAME_MS.load(Ordering::Relaxed)
    );
    let _ = t.out.flush();
}

/// Ends the route after `e`: a run that had started keeps its route label
/// and records a stop; a run that had not started is a failed route and the
/// benchmark continues as a normal one.
fn stop(e: &RouteError) {
    if !DONE.swap(true, Ordering::Relaxed) {
        larp_hle::world::failed();
        tracing::warn!("bench route: stopped: {e}");
        let setup = SETUP_BEGAN.load(Ordering::Relaxed);
        match bench::route_state() {
            RouteState::Running => bench::set_route_state(RouteState::Stopped),
            RouteState::Pending | RouteState::Failed if setup => {
                bench::set_route_state(RouteState::FailedAfterSetup)
            }
            RouteState::Pending | RouteState::Failed => bench::set_route_state(RouteState::Failed),
            RouteState::FailedAfterSetup | RouteState::Stopped => {}
        }
        // Best effort: put the player back under the game's control after any
        // stop once setup began. It may still be in the route's car, or have
        // been left in the air; the route may also have stopped on a fault.
        if setup {
            release_player();
        }
    }
}

/// Undoes the player's freeze and collision changes, ignoring errors: the
/// route may already be in a bad state. The route's mover or car is not
/// restored here.
fn release_player() {
    let Ok(me) = player() else {
        return;
    };
    if !me.valid() {
        return;
    }
    let _ = call(
        SET_ENTITY_COLLISION,
        &[me.0[0], me.0[1], flag(true), flag(true), flag(true)],
    );
    let _ = freeze(me, false);
}

/// In front of PLAYER_PED_ID's handler.
unsafe extern "system" fn player_ped_id(ctx: *mut NativeContext) {
    // SAFETY: the game passes its native context.
    let query = unsafe { (*ctx).argc } < 0;
    if !query
        && !DONE.load(Ordering::Relaxed)
        && TICKING
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
    {
        let _ticking = Ticking;
        if std::panic::catch_unwind(tick).is_err() {
            stop(&RouteError::Failed("a step panicked".into()));
        }
    }
    let original = TRAMPOLINE.load(Ordering::Relaxed);
    // SAFETY: the trampoline runs the handler's displaced head, then the
    // rest of it, with the game's context.
    unsafe {
        std::mem::transmute::<usize, unsafe extern "system" fn(*mut NativeContext)>(original)(ctx)
    };
}

fn image_size(base: usize) -> Option<usize> {
    static SIZE: OnceLock<usize> = OnceLock::new();
    if let Some(s) = SIZE.get() {
        return Some(*s);
    }
    let pe = base as u64 + u64::from(read::<u32>(base as u64 + 0x3c)?);
    let size = read::<u32>(pe + 24 + 56)? as usize;
    Some(*SIZE.get_or_init(|| size))
}

/// Hooks PLAYER_PED_ID's handler when `LARP_ROUTE` names a route.
/// On another game build, or with a handler not as expected, the route is
/// left off (a benchmark run then goes on without it).
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped and nothing of it runs
/// yet.
pub unsafe fn apply_asked(base: usize, hash: &str) {
    let Some(asked) = std::env::var("LARP_ROUTE")
        .ok()
        .filter(|v| !v.trim().is_empty())
    else {
        return;
    };
    let give_up = |why: &str| {
        tracing::warn!(route = %asked, "bench route: off: {why}");
        bench::set_route_state(RouteState::Failed);
    };
    let Some(route) = bench::route() else {
        return give_up("unknown route (world, watch, downtown, drive or spots)");
    };
    if route == Route::World && !hash.eq_ignore_ascii_case(larp_hle::weather::RETAIL_BUILD) {
        return give_up("World controls require game build 1.0.2.1");
    }
    if route == Route::Spots
        && let Err(why) = bench::load_spots()
    {
        return give_up(&why);
    }
    let Some(size) = image_size(base) else {
        return give_up("the image's PE header is not readable");
    };
    // The PE header's timestamp.
    let stamp = (|| {
        let pe = base as u64 + u64::from(read::<u32>(base as u64 + 0x3c)?);
        read::<u32>(pe + 8)
    })();
    if stamp != Some(BUILD) {
        return give_up("the routes know game build 1.0.2.1 only");
    }
    for n in ALL {
        if n.rva + 0x100 > size {
            return give_up("a native handler is outside the image");
        }
        // SAFETY: inside the mapped image (checked above); handler_id checks
        // the cold block it follows is inside the image too.
        let id = unsafe { handler_id(base, size, base + n.rva) };
        if id != Some(n.id) {
            return give_up(&format!("{} is not where 1.0.2.1 has it", n.name));
        }
    }
    let at = base + PLAYER_PED_ID.rva;
    // SAFETY: inside the mapped image (checked above).
    let head = unsafe { std::slice::from_raw_parts(at as *const u8, PLAYER_PED_ID_PROLOGUE.len()) };
    if head != PLAYER_PED_ID_PROLOGUE {
        return give_up("PLAYER_PED_ID's handler is already changed (another hook?)");
    }
    let jump = |to: usize| -> [u8; 14] {
        let mut j = [0xff, 0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        j[6..].copy_from_slice(&(to as u64).to_le_bytes());
        j
    };
    // SAFETY: a fresh page of our own for the trampoline.
    let trampoline = unsafe {
        VirtualAlloc(
            std::ptr::null(),
            64,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_EXECUTE_READWRITE,
        )
    }
    .cast::<u8>();
    if trampoline.is_null() {
        return give_up("no memory for the hook");
    }
    // SAFETY: our page: the displaced head, then a jump back after it.
    unsafe {
        std::ptr::copy_nonoverlapping(head.as_ptr(), trampoline, head.len());
        let back = jump(at + head.len());
        std::ptr::copy_nonoverlapping(back.as_ptr(), trampoline.add(head.len()), back.len());
    }
    BASE.store(base, Ordering::Relaxed);
    TRAMPOLINE.store(trampoline as usize, Ordering::Relaxed);
    *STATE.lock().unwrap_or_else(|e| e.into_inner()) = Some(Driver::new(route));
    let patch = jump(player_ped_id as unsafe extern "system" fn(*mut NativeContext) as usize);
    let mut old = 0;
    // SAFETY: the handler's head (checked above), made writable for the
    // write and put back; nothing of the image runs yet.
    unsafe {
        if VirtualProtect(
            at as *const _,
            patch.len(),
            PAGE_EXECUTE_READWRITE,
            &mut old,
        ) == 0
        {
            return give_up(&format!(
                "the handler would not become writable (error {})",
                GetLastError()
            ));
        }
        std::ptr::copy_nonoverlapping(patch.as_ptr(), at as *mut u8, patch.len());
        VirtualProtect(at as *const _, patch.len(), old, &mut old);
        FlushInstructionCache(GetCurrentProcess(), at as *const _, patch.len());
    }
    if route == Route::World {
        larp_hle::world::enable();
    }
    tracing::info!(
        route = route.name(),
        natives = ALL.len(),
        "bench route: natives checked, the route runs from the game's script tick (PLAYER_PED_ID)"
    );
}

/// The routes' plan: which route, its fixed places, and how it stands (from VIctory's
/// `victory_core::bench`, with the `spots` route added).
mod bench {
    use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};

    /// A fixed route for benchmark runs (`LARP_ROUTE`): the same places, the same way, on
    /// every machine (game build 1.0.2.1).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Route {
        /// `downtown`: a noclip flight around a 2400 m square over the city, at 30 m/s, 40 m
        /// above the ground, the camera sweeping side to side.
        Downtown,
        /// `drive`: experimental. The game's AI drives the player's car to a fixed road point
        /// and back, with traffic, but may choose different roads; its measured scenes and lap
        /// times are not comparable between runs.
        Drive,
        /// `spots`: the player frozen at each of [`spots`] in turn, the camera fixed, each
        /// held for its time after [`SPOT_SETTLE`].
        Spots,
        /// `watch`: changes nothing; reports the control gate in the beacon.
        Watch,
        /// Manual time and sky controls. Never enter benchmark setup.
        World,
    }

    impl Route {
        /// The route `LARP_ROUTE` names (case ignored), if any.
        pub fn parse(name: &str) -> Option<Route> {
            match name.trim().to_ascii_lowercase().as_str() {
                "downtown" => Some(Route::Downtown),
                "drive" => Some(Route::Drive),
                "spots" => Some(Route::Spots),
                "watch" => Some(Route::Watch),
                "world" => Some(Route::World),
                _ => None,
            }
        }

        /// Its name, as `LARP_ROUTE` takes it.
        pub fn name(self) -> &'static str {
            match self {
                Route::Downtown => "downtown",
                Route::Drive => "drive",
                Route::Spots => "spots",
                Route::Watch => "watch",
                Route::World => "world",
            }
        }
    }

    /// Whether the route may begin: always, or once the file `LARP_ROUTE_GO` names exists
    /// (a watcher creates it when the player is known to be in control: past the prologue).
    pub fn go_given() -> bool {
        static GO: OnceLock<Option<String>> = OnceLock::new();
        static GIVEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if GIVEN.load(Ordering::Relaxed) {
            return true;
        }
        let given = GO
            .get_or_init(|| std::env::var("LARP_ROUTE_GO").ok().filter(|v| !v.trim().is_empty()))
            .as_ref()
            .is_none_or(|path| std::path::Path::new(path).exists());
        if given {
            GIVEN.store(true, Ordering::Relaxed);
        }
        given
    }

    /// The route asked for with `LARP_ROUTE`, if a known one.
    pub fn route() -> Option<Route> {
        static ROUTE: OnceLock<Option<Route>> = OnceLock::new();
        *ROUTE.get_or_init(|| std::env::var("LARP_ROUTE").ok().and_then(|v| Route::parse(&v)))
    }

    static ROUTE_STATE: AtomicU8 = AtomicU8::new(RouteState::Pending as u8);

    /// How the route asked for stands.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    #[repr(u8)]
    pub enum RouteState {
        /// Asked for, not started yet.
        Pending,
        /// Under way.
        Running,
        /// Could not start: another build, a handler mismatch, or a fault before the route
        /// began. The run goes on as a normal one.
        Failed,
        /// Failed after setup had begun to change the world (time, weather, invincibility,
        /// player position): the run's figures are not comparable.
        FailedAfterSetup,
        /// Ran, then stopped early.
        Stopped,
    }

    impl RouteState {
        fn name(self) -> &'static str {
            match self {
                RouteState::Pending => "pending",
                RouteState::Running => "running",
                RouteState::Failed => "failed",
                RouteState::FailedAfterSetup => "failed_after_setup",
                RouteState::Stopped => "stopped",
            }
        }
    }

    /// Sets how the route stands.
    pub fn set_route_state(state: RouteState) {
        ROUTE_STATE.store(state as u8, Ordering::Relaxed);
    }

    /// How the route asked for stands.
    pub fn route_state() -> RouteState {
        match ROUTE_STATE.load(Ordering::Relaxed) {
            x if x == RouteState::Running as u8 => RouteState::Running,
            x if x == RouteState::Failed as u8 => RouteState::Failed,
            x if x == RouteState::FailedAfterSetup as u8 => RouteState::FailedAfterSetup,
            x if x == RouteState::Stopped as u8 => RouteState::Stopped,
            _ => RouteState::Pending,
        }
    }

    /// Starts the route only if it is still pending. A concurrent failure wins; the caller
    /// must stop.
    pub fn try_start_route() -> bool {
        ROUTE_STATE
            .compare_exchange(
                RouteState::Pending as u8,
                RouteState::Running as u8,
                Ordering::Relaxed,
                Ordering::Relaxed,
            )
            .is_ok()
    }

    /// The `downtown` flight: the square's corner (x, y), the ground height the flight is
    /// measured from where the ground has not streamed in yet, the side in metres, the speed
    /// in m/s and the height above the ground.
    pub const DOWNTOWN_CORNER: (f32, f32) = (-2600.0, -1000.0);
    pub const DOWNTOWN_GROUND: f32 = 5.0;
    pub const DOWNTOWN_SIDE: f32 = 2400.0;
    pub const DOWNTOWN_SPEED: f32 = 30.0;
    pub const DOWNTOWN_UP: f32 = 40.0;

    /// The `drive` route's two points (absolute map x, y), driven in order and around again.
    pub const DRIVE_WAYPOINTS: [(f32, f32); 2] = [(-2556.0, 6948.0), (-2405.0, 6862.5)];

    /// The game's heading (degrees, 0 north, counter-clockwise) of travel from `from` to `to`.
    pub fn heading(from: (f32, f32), to: (f32, f32)) -> f32 {
        (-(to.0 - from.0)).atan2(to.1 - from.1).to_degrees()
    }

    /// Where the `downtown` flight is `seconds` after it started: (x, y), the heading, and
    /// the laps completed. Corner, then +x, +y, back -x, -y.
    pub fn downtown_at(seconds: f32) -> ((f32, f32), f32, u32) {
        let side = DOWNTOWN_SIDE;
        let corners = [(0.0, 0.0), (side, 0.0), (side, side), (0.0, side), (0.0, 0.0)];
        let travelled = seconds.max(0.0) * DOWNTOWN_SPEED;
        let d = travelled % (4.0 * side);
        let leg = ((d / side) as usize).min(3);
        let f = (d - leg as f32 * side) / side;
        let (a, b) = (corners[leg], corners[leg + 1]);
        let (x0, y0) = DOWNTOWN_CORNER;
        let at = (x0 + a.0 + (b.0 - a.0) * f, y0 + a.1 + (b.1 - a.1) * f);
        (at, heading(a, b), (travelled / (4.0 * side)) as u32)
    }

    /// The camera's sweep (radians, relative to the heading) `seconds` into the flight: +-60
    /// degrees over a 6 s period.
    pub fn downtown_sweep(seconds: f32) -> f32 {
        (seconds * std::f32::consts::TAU / 6.0).sin() * 60f32.to_radians()
    }

    /// The flight's height over smoothed ground `ground` (none yet: the reference height).
    pub fn downtown_height(ground: Option<f32>) -> f32 {
        let floor = DOWNTOWN_GROUND + DOWNTOWN_UP;
        ground.map_or(floor, |g| floor.max(g + DOWNTOWN_UP))
    }

    /// One place of the `spots` route.
    #[derive(Clone, Debug, PartialEq)]
    pub struct Spot {
        pub name: String,
        pub x: f32,
        pub y: f32,
        /// The height to stand at; none: on the ground found there.
        pub z: Option<f32>,
        /// The game's heading, degrees (0 north, counter-clockwise).
        pub heading: f32,
        /// Seconds held (and measured) after [`SPOT_SETTLE`].
        pub hold: f32,
        /// The camera's pitch, radians (negative looks down).
        pub pitch: f32,
    }

    /// Time on a spot before its hold: streaming, first-use work and pipelines settle.
    pub const SPOT_SETTLE_DEFAULT: Duration = Duration::from_secs(20);

    fn secs_env(name: &str, cell: &'static OnceLock<Option<Duration>>) -> Option<Duration> {
        *cell.get_or_init(|| std::env::var(name).ok().and_then(|v| v.trim().parse::<f32>().ok()).map(Duration::from_secs_f32))
    }

    /// `LARP_ROUTE_SETTLE=<s>`, else 20 s.
    pub fn spot_settle() -> Duration {
        static C: OnceLock<Option<Duration>> = OnceLock::new();
        secs_env("LARP_ROUTE_SETTLE", &C).unwrap_or(SPOT_SETTLE_DEFAULT)
    }

    /// `LARP_ROUTE_GROUND_WAIT=<s>`: how long a spot's ground may take to load (else 60 s).
    pub fn ground_wait() -> Option<Duration> {
        static C: OnceLock<Option<Duration>> = OnceLock::new();
        secs_env("LARP_ROUTE_GROUND_WAIT", &C)
    }

    /// `LARP_ROUTE_WALK=<s>`: after each hold, the player unfrozen for this long (stage `walk`;
    /// the bench walks them with scripted input).
    pub fn spot_walk() -> Option<Duration> {
        static C: OnceLock<Option<Duration>> = OnceLock::new();
        secs_env("LARP_ROUTE_WALK", &C).filter(|d| !d.is_zero())
    }

    /// `LARP_ROUTE_SKIP_NO_GROUND=1`: a spot whose ground never loads (water) is skipped, not fatal.
    pub fn skip_no_ground() -> bool {
        static C: OnceLock<bool> = OnceLock::new();
        *C.get_or_init(|| std::env::var("LARP_ROUTE_SKIP_NO_GROUND").is_ok_and(|v| v.trim() == "1"))
    }

    /// The spots when `LARP_ROUTE_SPOTS` names no file: places from 6stars' and VIctory's
    /// lists, 60 s each, facing north. Untried as views: record better ones in a file.
    #[cfg(test)]
    pub const DEFAULT_SPOTS_FOR_TEST: &str = DEFAULT_SPOTS;

    const DEFAULT_SPOTS: &str = "\
downtown        -622   -936  ground   0  60
downtown-corner -2600  -1000 ground   0  60
keys-house      -2350  -5530 ground   0  60
gellhorn-gas    -6350  3515  ground  90  60
lake-motel      -5350  3490  ground  90  60
";

    /// Parses a spots list: one spot a line, `name x y z|ground heading hold [pitch]`, `#`
    /// starts a comment.
    pub fn parse_spots(text: &str) -> Result<Vec<Spot>, String> {
        let mut out = Vec::new();
        for (n, line) in text.lines().enumerate() {
            let line = line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let w: Vec<&str> = line.split_whitespace().collect();
            let bad = || format!("spots line {}: `{line}`: want `name x y z|ground heading hold [pitch]`", n + 1);
            if !(6..=7).contains(&w.len()) {
                return Err(bad());
            }
            let num = |s: &str| s.parse::<f32>().ok().filter(|v| v.is_finite());
            let z = if w[3].eq_ignore_ascii_case("ground") { None } else { Some(num(w[3]).ok_or_else(bad)?) };
            let spot = Spot {
                name: w[0].to_owned(),
                x: num(w[1]).ok_or_else(bad)?,
                y: num(w[2]).ok_or_else(bad)?,
                z,
                heading: num(w[4]).ok_or_else(bad)?,
                hold: num(w[5]).filter(|&h| h > 0.0).ok_or_else(bad)?,
                pitch: w.get(6).map_or(Some(-0.1), |s| num(s)).ok_or_else(bad)?,
            };
            out.push(spot);
        }
        if out.is_empty() {
            return Err("the spots list is empty".into());
        }
        Ok(out)
    }

    static SPOTS: OnceLock<Vec<Spot>> = OnceLock::new();

    /// Reads the spots: `LARP_ROUTE_SPOTS`' file, else [`DEFAULT_SPOTS`].
    pub fn load_spots() -> Result<(), String> {
        let text = match std::env::var("LARP_ROUTE_SPOTS").ok().filter(|v| !v.trim().is_empty()) {
            Some(path) => std::fs::read_to_string(&path).map_err(|e| format!("LARP_ROUTE_SPOTS {path}: {e}"))?,
            None => DEFAULT_SPOTS.to_owned(),
        };
        let spots = parse_spots(&text)?;
        tracing::info!(n = spots.len(), "bench route: spots: {}", spots.iter().map(|s| s.name.as_str()).collect::<Vec<_>>().join(", "));
        let _ = SPOTS.set(spots);
        Ok(())
    }

    /// The spots read by [`load_spots`].
    pub fn spots() -> &'static [Spot] {
        SPOTS.get().map_or(&[], Vec::as_slice)
    }

    /// Whether the spots start over after the last (`LARP_ROUTE_SPOTS_LOOP=1`).
    pub fn spots_loop() -> bool {
        static LOOP: OnceLock<bool> = OnceLock::new();
        *LOOP.get_or_init(|| std::env::var("LARP_ROUTE_SPOTS_LOOP").is_ok_and(|v| v.trim() == "1"))
    }

    static LAPS: AtomicU32 = AtomicU32::new(0);

    /// Counts a pass over every spot.
    pub fn count_lap() {
        LAPS.fetch_add(1, Ordering::Relaxed);
    }

    /// The spot held, its stage (`loading`, `settle`, `hold`, `done`) and since when.
    static STAGE: Mutex<Option<(usize, &'static str, Instant)>> = Mutex::new(None);

    /// Sets the spot held and its stage.
    pub fn set_stage(i: usize, stage: &'static str) {
        *STAGE.lock().unwrap_or_else(|e| e.into_inner()) = Some((i, stage, Instant::now()));
    }

    /// The beacon's `route` value: null without a route.
    pub fn beacon_json() -> String {
        let Some(route) = route() else {
            return "null".into();
        };
        let state = route_state().name();
        let stage = *STAGE.lock().unwrap_or_else(|e| e.into_inner());
        match stage {
            Some((i, stage, since)) if route == Route::Spots => {
                let name = spots().get(i).map_or("", |s| s.name.as_str());
                format!(
                    "{{\"name\":\"spots\",\"state\":\"{state}\",\"spot\":\"{name}\",\"index\":{i},\"stage\":\"{stage}\",\"for\":{:.1},\"laps\":{},\"control\":{}}}",
                    since.elapsed().as_secs_f32(),
                    LAPS.load(Ordering::Relaxed),
                    super::control_json()
                )
            }
            _ => format!(
                "{{\"name\":\"{}\",\"state\":\"{state}\",\"control\":{}}}",
                route.name(),
                super::control_json()
            ),
        }
    }
}

/// The beacon's `route` value (`null` without `LARP_ROUTE`).
pub fn beacon_json() -> String {
    bench::beacon_json()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn world_never_runs_the_benchmark_setup() {
        let route = Route::parse("world").unwrap();
        assert_eq!(route, Route::World);
        assert_eq!(route.name(), "world");
        let mut driver = Driver::new(route);
        assert!(matches!(driver.setup(), Ok(Phase::WaitPlayer)));
        assert!(!driver.started);
    }

    #[test]
    fn vectors_take_two_cells() {
        let v = vector(1.0, 2.0, 3.0);
        assert_eq!(v[0] as u32, 1.0f32.to_bits());
        assert_eq!((v[0] >> 32) as u32, 2.0f32.to_bits());
        assert_eq!(v[1], u64::from(3.0f32.to_bits()));
        assert_eq!(int(-1), 0xffff_ffff);
    }

    #[test]
    fn a_handler_reads_the_id_in_its_cold_block() {
        let mut code = vec![0u8; 0x60];
        code[..4].copy_from_slice(&[0x83, 0x79, 0x10, 0x00]);
        code[4..6].copy_from_slice(&[0x0f, 0x88]);
        // js rel32 from after the six-byte instruction to 0x40.
        code[6..10].copy_from_slice(&(0x40i32 - 10).to_le_bytes());
        code[0x40..0x42].copy_from_slice(&[0x48, 0xb8]);
        let id = 0x1122_3344_5566_7788u64;
        code[0x42..0x4a].copy_from_slice(&id.to_le_bytes());
        let base = code.as_ptr() as usize;
        // SAFETY: the test's own buffer is mapped and long enough.
        assert_eq!(unsafe { handler_id(base, code.len(), base) }, Some(id));
    }

    #[test]
    fn a_short_jump_and_a_second_register_encode_the_same_id() {
        for (jump, opcode) in [
            (vec![0x78, (0x40i8 - 6) as u8], [0x48u8, 0xb8]),
            (vec![0x0f, 0x88, 0x36, 0x00, 0x00, 0x00], [0x49, 0xba]),
        ] {
            let mut code = vec![0u8; 0x60];
            code[..4].copy_from_slice(&[0x83, 0x79, 0x10, 0x00]);
            code[4..4 + jump.len()].copy_from_slice(&jump);
            code[0x40..0x42].copy_from_slice(&opcode);
            let id = 0x8877_6655_4433_2211u64;
            code[0x42..0x4a].copy_from_slice(&id.to_le_bytes());
            let base = code.as_ptr() as usize;
            // SAFETY: the test's own buffer is mapped and long enough.
            assert_eq!(unsafe { handler_id(base, code.len(), base) }, Some(id));
        }
    }

    #[test]
    fn a_cold_block_outside_the_image_is_refused() {
        let mut code = vec![0u8; 0x60];
        code[..4].copy_from_slice(&[0x83, 0x79, 0x10, 0x00]);
        code[4..6].copy_from_slice(&[0x0f, 0x88]);
        // js rel32 to 0x1000, well outside this 0x60-byte image.
        code[6..10].copy_from_slice(&(0x1000i32 - 10).to_le_bytes());
        let base = code.as_ptr() as usize;
        // SAFETY: the test's own buffer is mapped and long enough.
        assert_eq!(unsafe { handler_id(base, code.len(), base) }, None);
    }

    #[test]
    fn a_handler_without_the_usual_head_is_refused() {
        let code = vec![0u8; 0x60];
        let base = code.as_ptr() as usize;
        // SAFETY: the test's own buffer is mapped and long enough.
        assert_eq!(unsafe { handler_id(base, code.len(), base) }, None);
    }

    #[test]
    fn election_needs_sixty_frames_and_replaces_a_lost_thread() {
        let mut driver = Driver::new(Route::Downtown);
        for frame in 0..60 {
            assert!(!driver.elected(frame, 7));
        }
        assert!(driver.elected(60, 7));
        assert!(driver.elected(61, 7));
        assert!(!driver.elected(62, 8));
        assert!(!driver.elected(151, 8));
        for frame in 152..=210 {
            assert!(!driver.elected(frame, 8));
        }
        assert!(driver.elected(211, 8));
    }

    #[test]
    fn losing_the_thread_after_start_is_reported() {
        let mut driver = Driver::new(Route::Downtown);
        for frame in 0..60 {
            assert!(!driver.elected(frame, 7));
        }
        assert!(driver.elected(60, 7));
        assert!(driver.elected(61, 7));
        driver.started = true;
        assert!(!driver.elected(151, 8));
        assert!(driver.thread_lost);
    }

    #[test]
    fn a_fault_in_a_guarded_call_is_caught() {
        unsafe extern "system" fn fault(_: usize, _: usize) -> u64 {
            // SAFETY: deliberately unmapped (aligned: debug builds check alignment before
            // the read); the guard is what is tested.
            unsafe { std::ptr::read_volatile(8 as *const u64) }
        }
        // SAFETY: deliberately faults; the guard catches it.
        let caught = unsafe { guarded(fault as *const () as usize, 0, 0) };
        assert!(matches!(caught, Err(Fault(_))));
    }

    #[test]
    fn a_leg_is_stalled_only_after_the_limit_and_out_of_reach() {
        assert!(!leg_stalled(Duration::from_secs(599), 100.0));
        assert!(leg_stalled(Duration::from_secs(601), 100.0));
        assert!(!leg_stalled(Duration::from_secs(601), REACHED_M - 1.0));
    }

    #[test]
    fn spots_parse_and_refuse() {
        let s = bench::parse_spots("# c\na 1 2 ground 90 30\nb -1.5 2 10 0 5 -0.3 # x\n").unwrap();
        assert_eq!(s.len(), 2);
        assert_eq!((s[0].z, s[0].heading, s[0].hold, s[0].pitch), (None, 90.0, 30.0, -0.1));
        assert_eq!((s[1].x, s[1].z, s[1].pitch), (-1.5, Some(10.0), -0.3));
        assert!(bench::parse_spots("a 1 2 ground 90").is_err());
        assert!(bench::parse_spots("a 1 2 ground 90 0").is_err());
        assert!(bench::parse_spots("# only\n").is_err());
        assert!(bench::parse_spots(bench::DEFAULT_SPOTS_FOR_TEST).is_ok());
    }
}
