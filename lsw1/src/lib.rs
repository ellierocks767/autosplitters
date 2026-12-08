//! LEGO Star Wars 1 (GameCube) autosplitter for Dolphin and Podrace, kept in step with
//! `dolphin.asl`. Works on Linux and Windows.
//!
//! Every address and rule here comes from the game's code (the lsw1 decomp): chapters
//! split when their level ends, which is when the game requests the chapter's outro or
//! status level, and the final splits come when the boss room's end scene starts.

#![no_std]

use asr::{
    future::{next_tick, retry},
    settings::Gui,
    string::ArrayCString,
    timer::{self, TimerState},
    Address, Endian, FromEndian, MemoryRangeFlags, Process,
};

asr::async_main!(stable);
asr::panic_handler!();

/// The door the player last came through (a 16-byte name), cleared by a level load.
const DOOR: u32 = 0x801DC964;
/// Nonzero while a cutscene plays (`lbl_8040AFAC`: set by `fn_8011D6A4` when a scene
/// starts, cleared by `fn_8011E968` when it ends), then the scene that started last
/// (`lbl_8040AFB0`, set with it and never cleared).
const SCENE_PLAYING: u32 = 0x8040AFAC;
/// A scene's header pointer is at +8; the header's +4 is the scene's own music track
/// (-1 for none), which `PlayCutMusic` (`fn_8006CF50`) starts with the scene.
const SCENE_HEADER: u32 = 8;
const HEADER_MUSIC: u32 = 4;
const SCENE: u32 = 0x8040AFB0;
// `poll` reads both with one read.
const _: () = assert!(SCENE == SCENE_PLAYING + 4);
/// The level-table index of the loaded level, then the requested one (`GAMESTATE`, -1
/// when none). The level switch copies the request into the level when its load starts
/// (the store at 0x800A1724 in the decomp's `game/main.s`; 124 is the title). A request
/// is held for the whole fade out before that (the fade check at 0x800A0268), which is
/// long enough for every tick to see it.
const LEVEL: u32 = 0x804093AC;
const GAMESTATE: u32 = 0x804093B0;
// `poll` reads both with one read.
const _: () = assert!(GAMESTATE == LEVEL + 4);
/// 0 in Story, 1 in Free Play.
const FREE_PLAY: u32 = 0x804091F8;
/// The level switch's read of the request (`lwz r10, lbl_804093B0` in Menu_FullReset).
/// Nocuts Noships 3.5 and later hook it (a Gecko C2 code, which replaces the
/// instruction with a branch to its code) to run Story's status screens without loading them.
/// The retail instruction there is `lwz r10, -0x6690(r13)` (0x814D9970).
const STATUS_SKIP_HOOK: u32 = 0x800A170C;

/// Whether a PowerPC instruction is an unconditional branch (`b`, primary opcode 18).
fn is_branch(instruction: u32) -> bool {
    instruction >> 26 == 18
}
/// The save slot in use (`lbl_80408234`), -1 for none. Choosing New Game on the title
/// menu sets it to -1 on the frame A is pressed, in the same block that requests the
/// Diner (`Menu_Unknown1_HandleSelection`, case 0). Loading a save requests the Diner from
/// the title too, a few frames after A, but keeps the slot it loaded. (That block also
/// sets the new-game intro flag, `lbl_80409118`, but Nocuts Noships clears it every frame
/// to skip the intro.)
const SAVE_SLOT: u32 = 0x80408234;
/// The level-table index of the Diner.
const DINER: i32 = 123;

const MEM1_SIZE: u64 = 0x2000000;

/// `gamestate` is the requested scene (-1 when none); the title screen is 124.
const TITLE: i32 = 124;
/// The NG+ wrong warps leave Ruin through this door (to the Episode II and Episode I
/// endings), and only they clear it straight to nothing.
const RUIN_WARP_DOOR: &[u8] = b"door_to_archive";

const PROCESS_NAMES: &[&str] = &[
    "dolphin-emu",
    "dolphin-emu-nogui",
    "Dolphin.exe",
    "DolphinQt2.exe",
    "DolphinWx.exe",
    "DolphinNoGUI.exe",
    "podrace-emu",
    "podrace-dolphin",
    "podrace-emu.exe",
    "podrace-dolphin.exe",
];

#[derive(Gui)]
struct Settings {
    /// Start on New Game
    #[default = true]
    newgame: bool,
    /// End on Darth Maul Outro (Any%)
    #[default = true]
    maul: bool,
    /// Split on every room (Any%)
    #[default = false]
    room: bool,
    /// End on Darth Vader Outro (All Minikits)
    #[default = false]
    vader: bool,
    /// End on A New Hope Outro (100% NSR)
    #[default = false]
    anh: bool,
    /// NG+: reset on New Game instead of the title screen
    #[default = false]
    ngplus: bool,
    /// Split on Ruin wrong warps (NG+: to the Episode I and II Endings)
    #[default = false]
    ruinwarp: bool,
}

/// Story chapters as level-table index ranges (the table at 0x801D68EC, 0xA8 bytes per
/// level): each runs from its `_Intro` to its `_Status` level. Room splits re-arm
/// whenever the loaded level moves to another chapter (or out of them, to the hub,
/// an ending or the title).
const CHAPTERS: &[(i32, i32)] = &[
    (NEGOTIATIONS, 6),
    (INVASION, 13),
    (ESCAPE, 22),
    (PODRACE, 32),
    (THEED, 43),
    (MAUL, 50),
    (KAMINO, 61),
    (FACTORY, 71),
    (72, 75), // Jedi Battle
    (GUNSHIP, 78),
    (DOOKU, 83),
    (86, 87), // Dogfight
    (CHANCELLOR, 97),
    (98, 99), // Grievous
    (KASHYYYK, 104),
    (RUIN, 110),
    (VADER, 115),
    (119, 122), // Bonus
];
const NEGOTIATIONS: i32 = 0;
const INVASION: i32 = 7;
const ESCAPE: i32 = 14;
const PODRACE: i32 = 23;
const THEED: i32 = 33;
const MAUL: i32 = 44;
const KAMINO: i32 = 52;
const FACTORY: i32 = 62;
const GUNSHIP: i32 = 76;
const DOOKU: i32 = 79;
const CHANCELLOR: i32 = 88;
const KASHYYYK: i32 = 100;
const RUIN: i32 = 105;
const VADER: i32 = 111;

/// Story's outro levels that lead only to their chapter's status screen (Nocuts
/// Noships' list): FailedNeg_Outro, Gungan_Outro2, Rescue_Outro, PodRace_Outro1/2,
/// Retake_Outro, Kamino_Outro1/2, Jedi_Outro, Dooku_Outro and Cruiser_Outro1/2.
const OUTROS: &[i32] = &[5, 12, 21, 30, 31, 42, 59, 60, 74, 82, 95, 96];
/// The first level of each vehicle chapter (PodRace_Arrival1, Gunship_A, Dogfight_A).
/// Under Nocuts Noships, requesting one in Story completes the chapter without loading it.
const VEHICLE_STARTS: &[i32] = &[PODRACE, GUNSHIP, 86];
/// Chapters whose skipped status screen continues straight into a vehicle chapter
/// (Escape into the podrace, Jedi Battle into Gunship), completing that one as well.
const BEFORE_VEHICLE: &[i32] = &[ESCAPE, 72];

/// The chapter (its first level index) a level belongs to.
fn chapter_of(level: i32) -> Option<i32> {
    CHAPTERS
        .iter()
        .find(|&&(first, last)| (first..=last).contains(&level))
        .map(|&(first, _)| first)
}

/// Whether requesting this level means its chapter's level has ended: it is the chapter's
/// status level, or an outro level that only leads there. The game requests one when a
/// chapter's last level ends, in Story and Free Play, with or without Nocuts Noships.
fn ends_chapter(request: i32) -> bool {
    OUTROS.contains(&request) || CHAPTERS.iter().any(|&(_, status)| status == request)
}

#[derive(Clone, Copy, Debug)]
enum Trigger {
    /// The door string changes to this door, in the room's chapter.
    Enter(&'static [u8]),
    /// The door string changes away from this door, in the room's chapter.
    Leave(&'static [u8]),
    /// This level (a level-table index) loads. For rooms reached by more than one
    /// door or wrong warp, or whose door never shows up.
    Level(i32),
}

struct Room {
    chapter: i32,
    trigger: Trigger,
}

const fn enter(chapter: i32, door: &'static [u8]) -> Room {
    Room {
        chapter,
        trigger: Trigger::Enter(door),
    }
}
const fn leave(chapter: i32, door: &'static [u8]) -> Room {
    Room {
        chapter,
        trigger: Trigger::Leave(door),
    }
}
const fn level(chapter: i32, index: i32) -> Room {
    Room {
        chapter,
        trigger: Trigger::Level(index),
    }
}

/// Room splits, laid out for the Any% route only, each taken once per chapter visit.
/// Other routes and categories, or going back a room, can split at the wrong time.
/// Door names repeat between levels (`door_3`, `door_8`, ...), so door rooms only count
/// in their own chapter.
const ROOMS: &[Room] = &[
    enter(NEGOTIATIONS, b"door_to_hangar"),
    enter(INVASION, b"door_into_ruins1"),
    enter(INVASION, b"door_into_ruins2"),
    leave(INVASION, b"door_into_ruins2"), // wrong warp
    enter(INVASION, b"door_swamp"),       // normal
    enter(ESCAPE, b"RescueA_RescueB"),
    enter(ESCAPE, b"RescueB_RescueC"),
    enter(ESCAPE, b"RescueC_RescueE"),
    enter(THEED, b"retakeA_retakeB"),
    enter(THEED, b"retakeB_retakeD"),
    enter(THEED, b"retakeD_retakeE"),
    enter(THEED, b"retakeE_retakeF"),
    enter(THEED, b"Palace_Hangar"),
    enter(KAMINO, b"door1in"),
    enter(KAMINO, b"door10out"),
    leave(KAMINO, b"door10out"),
    enter(KAMINO, b"door2corr"),
    enter(KAMINO, b"door_bossout"),
    enter(FACTORY, b"door_4"),
    enter(FACTORY, b"door_3in"),
    enter(FACTORY, b"door_5in"),
    enter(FACTORY, b"door_6in"),
    enter(FACTORY, b"door_8out"),
    enter(GUNSHIP, b"GunshipA_mid"),
    enter(GUNSHIP, b"GunshipA_B"),
    enter(DOOKU, b"door_main_in"),
    enter(CHANCELLOR, b"door_grev"),
    // Rooms 3 to 7 (Cruiser_B to Cruiser_F), normal or wrong warp.
    level(CHANCELLOR, 89),
    level(CHANCELLOR, 90),
    level(CHANCELLOR, 91),
    level(CHANCELLOR, 92),
    level(CHANCELLOR, 93),
    enter(KASHYYYK, b"door_to_beach"),
    enter(KASHYYYK, b"door_to_swamp"),
    enter(KASHYYYK, b"door_to_forest"),
    enter(RUIN, b"door_to_inside"),
    level(RUIN, 109), // Temple_C, normal or wrong warp
    enter(RUIN, b"door_to_control"),
    // Vader_B and Vader_C: the first door reads empty and the second has none.
    level(VADER, 113),
    level(VADER, 114),
    enter(VADER, b"door_fight"),
    enter(MAUL, b"door_2"),
    enter(MAUL, b"door_3"),
    // Maul_E, through door_17 or the wrong warp. Backing out of a failed wrong warp
    // only clears door_3 and stays in Maul_D, so it doesn't split.
    level(MAUL, 48),
    enter(MAUL, b"door_8"),
];

// One `Splits::taken` bit per room.
const _: () = assert!(ROOMS.len() <= 64);

/// The podrace lap door: its first two crossings (laps 1 to 2 and 2 to 3) are room
/// splits; the third rolls straight into the outro.
const PODRACE_LAP: &[u8] = b"door_B";
const PODRACE_LAP_SPLITS: u8 = 2;

#[derive(Clone, Copy, Default)]
struct Watched {
    gamestate: i32,
    level: i32,
    save_slot: i32,
    door: ArrayCString<16>,
    free_play: u32,
    /// Nocuts Noships' status screen skip is installed.
    status_skip: bool,
    scene_playing: u32,
    scene: u32,
    /// The scene that started last has its own music.
    scene_music: bool,
}

struct Emu {
    process: Process,
    ram: Address,
}

impl Emu {
    fn read<T: bytemuck::CheckedBitPattern + FromEndian>(&self, addr: u32) -> Option<T> {
        let off = addr.checked_sub(0x8000_0000)? as u64;
        self.process
            .read::<T>(self.ram + off)
            .ok()
            .map(|v| v.from_endian(Endian::Big))
    }

    fn read_door(&self) -> Option<ArrayCString<16>> {
        let off = (DOOR - 0x8000_0000) as u64;
        self.process.read(self.ram + off).ok()
    }

    /// Whether this scene's header names a music track. A stale or not yet set pointer
    /// reads as no music.
    fn scene_music(&self, scene: u32) -> bool {
        let music = || {
            let header: u32 = self.read(scene.checked_add(SCENE_HEADER)?)?;
            self.read::<i16>(header.checked_add(HEADER_MUSIC)?)
        };
        music().is_some_and(|track| track != -1)
    }

    fn poll(&self) -> Option<Watched> {
        let [level, gamestate]: [i32; 2] = self.read(LEVEL)?;
        let [scene_playing, scene]: [u32; 2] = self.read(SCENE_PLAYING)?;
        Some(Watched {
            gamestate,
            level,
            save_slot: self.read(SAVE_SLOT)?,
            door: self.read_door()?,
            free_play: self.read(FREE_PLAY)?,
            status_skip: is_branch(self.read(STATUS_SKIP_HOOK)?),
            scene_playing,
            scene,
            scene_music: self.scene_music(scene),
        })
    }
}

/// Finds Dolphin's emulated MEM1. Dolphin exposes it as a 32 MiB rw mapping;
/// bytes 0x1C..0x20 of GameCube memory hold the DVD magic 0xC2339F3D.
fn find_ram(process: &Process) -> Option<Address> {
    process
        .memory_ranges()
        .find(|range| {
            range
                .flags()
                .is_ok_and(|f| f.contains(MemoryRangeFlags::READ | MemoryRangeFlags::WRITE))
                && range.size().is_ok_and(|s| s == MEM1_SIZE)
                && range.address().is_ok_and(|a| {
                    process
                        .read::<u32>(a + 0x1C)
                        .is_ok_and(|m| u32::from_be(m) == 0xC233_9F3D)
                })
        })?
        .address()
        .ok()
}

fn attach() -> Option<Emu> {
    PROCESS_NAMES.iter().find_map(|name| {
        let process = Process::attach(name)?;
        let ram = find_ram(&process)?;
        Some(Emu { process, ram })
    })
}

fn door_is(door: &ArrayCString<16>, name: &[u8]) -> bool {
    door.as_bytes() == name
}

/// A cutscene started since the last tick. Nocuts Noships ends a scene on its first
/// frame, so the playing flag may never be seen set; the scene pointer still changes.
fn scene_started(old: &Watched, cur: &Watched) -> bool {
    (cur.scene != old.scene && cur.scene != 0) || (old.scene_playing == 0 && cur.scene_playing != 0)
}

/// The frame A is pressed on New Game: the title requests the Diner with no save slot.
fn new_game_chosen(old: &Watched, cur: &Watched) -> bool {
    cur.level == TITLE && old.gamestate != DINER && cur.gamestate == DINER && cur.save_slot == -1
}

fn should_start(s: &Settings, old: &Watched, cur: &Watched) -> bool {
    s.newgame && new_game_chosen(old, cur)
}

/// NG+ runs pass through the title screen, so they reset on the next New Game instead.
fn should_reset(s: &Settings, old: &Watched, cur: &Watched) -> bool {
    if s.ngplus {
        new_game_chosen(old, cur)
    } else {
        cur.gamestate == TITLE
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Action {
    Start,
    Reset,
    /// Reset, then start the next run on the same frame.
    Restart,
    Split,
}

fn action(
    s: &Settings,
    splits: &mut Splits,
    phase: TimerState,
    old: &Watched,
    cur: &Watched,
) -> Option<Action> {
    if chapter_of(old.level) != chapter_of(cur.level) {
        splits.taken = 0;
        splits.laps = 0;
        if splits.ended != chapter_of(cur.level) {
            splits.ended = None;
        }
    }
    if !matches!(phase, TimerState::Running | TimerState::Paused) {
        splits.pending = 0;
    }
    let reset = || {
        if should_start(s, old, cur) {
            Action::Restart
        } else {
            Action::Reset
        }
    };
    match phase {
        TimerState::NotRunning => should_start(s, old, cur).then_some(Action::Start),
        TimerState::Running | TimerState::Paused if should_reset(s, old, cur) => Some(reset()),
        TimerState::Running => should_split(s, splits, old, cur).then_some(Action::Split),
        // A finished NG+ run also restarts on the next New Game.
        TimerState::Ended if s.ngplus && should_reset(s, old, cur) => Some(reset()),
        _ => None,
    }
}

/// Split state carried between ticks.
#[derive(Default)]
struct Splits {
    /// Room splits already taken in this chapter visit, one bit per `ROOMS` entry.
    taken: u64,
    /// Podrace lap door crossings in this chapter visit.
    laps: u8,
    /// The chapter whose end has split in this visit: its outro and status level are
    /// both requested, and only the first counts.
    ended: Option<i32>,
    /// Chapter splits still owed, one per tick, when Nocuts Noships completes two
    /// chapters at once.
    pending: u8,
}

fn room_reached(room: &Room, old: &Watched, cur: &Watched) -> bool {
    // The door changes before the next room's level loads; `gamestate` covers a door
    // that requests a level in the same chapter on that frame.
    let here = chapter_of(cur.level) == Some(room.chapter)
        || chapter_of(cur.gamestate) == Some(room.chapter);
    let moved = old.door != cur.door;
    match room.trigger {
        Trigger::Enter(door) => here && moved && door_is(&cur.door, door),
        Trigger::Leave(door) => here && moved && door_is(&old.door, door),
        Trigger::Level(level) => cur.level == level && old.level != level,
    }
}

fn room_split(splits: &mut Splits, old: &Watched, cur: &Watched) -> bool {
    if chapter_of(cur.level) == Some(PODRACE)
        && old.door != cur.door
        && door_is(&cur.door, PODRACE_LAP)
    {
        splits.laps += 1;
        if splits.laps <= PODRACE_LAP_SPLITS {
            return true;
        }
    }
    for (i, room) in ROOMS.iter().enumerate() {
        if splits.taken & (1 << i) == 0 && room_reached(room, old, cur) {
            splits.taken |= 1 << i;
            return true;
        }
    }
    false
}

/// Chapters that end with this tick's new level request.
fn chapters_ended(splits: &mut Splits, old: &Watched, cur: &Watched) -> u8 {
    let request = cur.gamestate;
    if request == old.gamestate {
        return 0;
    }
    // Nocuts Noships' Story hook (see `STATUS_SKIP_HOOK`) completes a vehicle chapter as
    // soon as its first level is requested, and the vehicle chapter after Escape or Jedi
    // Battle along with them, without that request ever being seen.
    let skipping = cur.status_skip && cur.free_play == 0;
    if skipping && VEHICLE_STARTS.contains(&request) {
        return 1;
    }
    let Some(chapter) = chapter_of(request).filter(|_| ends_chapter(request)) else {
        return 0;
    };
    if splits.ended == Some(chapter) {
        return 0;
    }
    splits.ended = Some(chapter);
    if skipping && BEFORE_VEHICLE.contains(&chapter) {
        2
    } else {
        1
    }
}

/// The final boss rooms (the door they are entered by) whose end scene ends the run.
const MAUL_END: (i32, &[u8]) = (MAUL, b"door_8");
const VADER_END: (i32, &[u8]) = (VADER, b"door_fight");
const ANH_END: (i32, &[u8]) = (119, b"door_from_room2");

/// The end scene in this boss room started: a scene with its own music.
fn end_scene(end: (i32, &[u8]), old: &Watched, cur: &Watched) -> bool {
    chapter_of(cur.level) == Some(end.0)
        && door_is(&cur.door, end.1)
        && scene_started(old, cur)
        && cur.scene_music
}

fn should_split(s: &Settings, splits: &mut Splits, old: &Watched, cur: &Watched) -> bool {
    splits.pending += chapters_ended(splits, old, cur);
    if splits.pending > 0 {
        splits.pending -= 1;
        return true;
    }
    if s.room && room_split(splits, old, cur) {
        return true;
    }
    if s.maul && end_scene(MAUL_END, old, cur) {
        return true;
    }
    if s.vader && end_scene(VADER_END, old, cur) {
        return true;
    }
    if s.anh && end_scene(ANH_END, old, cur) {
        return true;
    }
    if s.ruinwarp && door_is(&old.door, RUIN_WARP_DOOR) && cur.door.as_bytes().is_empty() {
        return true;
    }
    false
}

async fn main() {
    let mut settings = Settings::register();

    loop {
        let emu = retry(attach).await;
        let mut old: Option<Watched> = None;
        let mut splits = Splits::default();

        while emu.process.is_open() {
            settings.update();

            let Some(cur) = emu.poll() else {
                // RAM went away (emulation stopped); re-scan.
                if find_ram(&emu.process) != Some(emu.ram) {
                    break;
                }
                next_tick().await;
                continue;
            };

            if let Some(old) = old {
                match action(&settings, &mut splits, timer::state(), &old, &cur) {
                    Some(Action::Start) => timer::start(),
                    Some(Action::Reset) => timer::reset(),
                    Some(Action::Restart) => {
                        timer::reset();
                        timer::start();
                    }
                    Some(Action::Split) => timer::split(),
                    None => {}
                }
            }
            old = Some(cur);

            next_tick().await;
        }

        timer::pause_game_time();
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::{format, string::String, vec::Vec};

    fn door(name: &str) -> ArrayCString<16> {
        let mut bytes = [0u8; 16];
        bytes[..name.len()].copy_from_slice(name.as_bytes());
        bytemuck::cast(bytes)
    }

    fn at(name: &str) -> Watched {
        Watched {
            door: door(name),
            ..Watched::default()
        }
    }

    fn settings(room: bool, maul: bool) -> Settings {
        Settings {
            newgame: true,
            ngplus: false,
            maul,
            room,
            vader: false,
            anh: false,
            ruinwarp: false,
        }
    }

    fn names(list: &[&[u8]]) -> Vec<String> {
        let mut v: Vec<String> = list
            .iter()
            .map(|n| String::from_utf8(n.to_vec()).unwrap())
            .collect();
        v.sort();
        v
    }

    /// In a chapter's level, with this door.
    fn inside(level: i32, name: &str) -> Watched {
        Watched {
            level,
            gamestate: -1,
            ..at(name)
        }
    }

    fn quoted_lines<'a>(asl: &'a str, from: &'a str) -> impl Iterator<Item = &'a str> {
        asl.lines()
            .skip_while(move |l| !l.contains(from))
            .skip(1)
            .take_while(|l| !l.trim_start().starts_with("};"))
    }

    /// The chapters and rooms are a hand port of `dolphin.asl`; keep them identical.
    #[test]
    fn rooms_match_dolphin_asl() {
        let asl = include_str!("../dolphin.asl");
        let chapters: Vec<(i32, i32)> = quoted_lines(asl, "var chapters = new int[][] {")
            .map(|l| {
                let nums: Vec<i32> = l
                    .split(['{', '}'])
                    .nth(1)
                    .unwrap()
                    .split(',')
                    .map(|n| n.trim().parse().unwrap())
                    .collect();
                (nums[0], nums[1])
            })
            .collect();
        assert_eq!(chapters, CHAPTERS);

        let rooms: Vec<String> = quoted_lines(asl, "vars.Rooms = new string[] {")
            .map(|l| l.trim().trim_end_matches(',').trim_matches('"').into())
            .collect();
        let expected: Vec<String> = ROOMS
            .iter()
            .map(|r| match r.trigger {
                Trigger::Enter(d) => format!("{} in {}", r.chapter, names(&[d])[0]),
                Trigger::Leave(d) => format!("{} out {}", r.chapter, names(&[d])[0]),
                Trigger::Level(l) => format!("{} level {l}", r.chapter),
            })
            .collect();
        assert_eq!(rooms, expected);

        for r in ROOMS {
            match r.trigger {
                // `read_door` reads 16 bytes, so a longer name could never match.
                Trigger::Enter(d) | Trigger::Leave(d) => assert!(d.len() <= 16),
                Trigger::Level(l) => assert_eq!(chapter_of(l), Some(r.chapter), "{l}"),
            }
        }
        assert!(asl.contains(&format!("vars.PodraceLapSplits = {PODRACE_LAP_SPLITS};")));
        assert!(asl.contains(&format!(
            "if (vars.ChapterOf(current.level) == {PODRACE} && old.door != current.door && current.door == \"{}\")",
            names(&[PODRACE_LAP])[0]
        )));
        assert!(asl.contains(&format!(
            "game.ReadValue(mem1 + 0x{:X}, out level)",
            LEVEL - 0x8000_0000
        )));
        assert!(asl.contains("if (vars.ChapterOf(current.level) != vars.ChapterOf(old.level)) {"));
    }

    #[test]
    fn door_rooms_only_split_in_their_chapter_on_a_door_change() {
        let on = settings(true, false);
        let negotiations = |d| inside(2, d);
        assert!(
            should_split(
                &on,
                &mut Splits::default(),
                &negotiations("door_x"),
                &negotiations("door_to_hangar")
            ),
            "entering a listed door"
        );
        assert!(
            !should_split(
                &on,
                &mut Splits::default(),
                &negotiations("door_to_hangar"),
                &negotiations("door_to_hangar")
            ),
            "no change, no split"
        );
        assert!(
            should_split(
                &on,
                &mut Splits::default(),
                &inside(55, "door10out"),
                &inside(55, "door_x")
            ),
            "leaving a listed door"
        );
        assert!(
            !should_split(
                &on,
                &mut Splits::default(),
                &inside(66, "door_x"),
                &inside(66, "door_3")
            ),
            "Maul's door_3 in Factory"
        );
        assert!(
            should_split(
                &on,
                &mut Splits::default(),
                &inside(123, "door_x"),
                &Watched {
                    gamestate: 2,
                    ..inside(123, "door_to_hangar")
                }
            ),
            "a door that requests a level of its chapter"
        );
        assert!(
            !should_split(
                &settings(false, false),
                &mut Splits::default(),
                &negotiations("door_x"),
                &negotiations("door_to_hangar")
            ),
            "setting off"
        );
    }

    #[test]
    fn level_rooms_split_when_the_level_loads() {
        let on = settings(true, false);
        let mut rooms = Splits::default();
        let mut step = |old: &Watched, cur: &Watched| {
            action(&on, &mut rooms, TimerState::Running, old, cur) == Some(Action::Split)
        };
        assert!(
            step(&inside(46, "door_x"), &inside(46, "door_3")),
            "into room 3"
        );
        assert!(
            !step(&inside(47, "door_3"), &inside(47, "")),
            "backing out of a failed wrong warp only clears door_3"
        );
        assert!(step(&inside(47, ""), &inside(48, "")), "Maul_E loads");
        assert!(!step(&inside(48, ""), &inside(48, "")));
        assert!(!step(&inside(48, ""), &inside(47, "")));
        assert!(
            !step(&inside(47, ""), &inside(48, "")),
            "only once per visit"
        );
    }

    #[test]
    fn rooms_split_once_per_chapter_visit() {
        let on = settings(true, false);
        let mut rooms = Splits::default();
        let mut step = |old: &Watched, cur: &Watched| {
            action(&on, &mut rooms, TimerState::Running, old, cur) == Some(Action::Split)
        };
        let cruiser = |d| inside(88, d);
        assert!(
            step(&cruiser("door_x"), &cruiser("door_grev")),
            "first time through"
        );
        assert!(
            !step(&cruiser("door_x"), &cruiser("door_grev")),
            "backtracking through it again"
        );
        assert!(!step(&cruiser("door_x"), &cruiser("door_x")));
        assert!(!step(&cruiser(""), &inside(123, "")), "back in the hub");
        assert!(
            step(&inside(88, "door_x"), &cruiser("door_grev")),
            "re-armed by leaving the chapter"
        );
    }

    #[test]
    fn podrace_splits_the_first_two_laps_each_visit_then_the_finish() {
        let on = settings(true, false);
        let mut rooms = Splits::default();
        let mut step =
            |old: &Watched, cur: &Watched| action(&on, &mut rooms, TimerState::Running, old, cur);
        let track = inside(27, "");
        let lap = inside(27, "door_B");
        for expected in [Some(Action::Split), Some(Action::Split), None] {
            assert_eq!(step(&track, &lap), expected, "crossing the lap door");
            assert_eq!(step(&lap, &track), None, "returning to the track");
        }
        let finished = Watched {
            gamestate: 30,
            ..track
        };
        assert_eq!(step(&track, &finished), Some(Action::Split), "finish");
        assert_eq!(step(&finished, &finished), None, "held request");

        let hub = inside(123, "");
        assert_eq!(step(&finished, &hub), None);
        assert_eq!(step(&hub, &track), None);
        assert_eq!(step(&track, &lap), Some(Action::Split), "next visit");

        assert!(
            !should_split(
                &on,
                &mut Splits::default(),
                &inside(66, ""),
                &inside(66, "door_B")
            ),
            "outside the podrace"
        );
    }

    #[test]
    fn starts_only_when_new_game_is_chosen() {
        let s = settings(false, false);
        let state = |level, gamestate, save_slot| Watched {
            level,
            gamestate,
            save_slot,
            ..Watched::default()
        };
        let title = state(TITLE, -1, -1);
        assert!(
            should_start(&s, &title, &state(TITLE, DINER, -1)),
            "New Game on the title menu"
        );
        assert!(
            should_start(&s, &state(TITLE, -1, 2), &state(TITLE, DINER, -1)),
            "New Game after quitting a loaded save"
        );
        assert!(
            !should_start(&s, &state(TITLE, -1, 0), &state(TITLE, DINER, 0)),
            "loading a save"
        );
        assert!(
            !should_start(&s, &state(TITLE, DINER, -1), &state(TITLE, DINER, -1)),
            "the request held through the fade out"
        );
        assert!(
            !should_start(&s, &state(3, -1, -1), &state(3, DINER, -1)),
            "quitting a level into the Diner"
        );
        let mut off = settings(false, false);
        off.newgame = false;
        assert!(
            !should_start(&off, &title, &state(TITLE, DINER, -1)),
            "setting off"
        );
    }

    #[test]
    fn ngplus_resets_on_new_game_not_the_title() {
        let state = |level, gamestate| Watched {
            level,
            gamestate,
            save_slot: -1,
            ..Watched::default()
        };
        let (title, new_game) = (state(TITLE, -1), state(TITLE, DINER));
        let any = settings(false, false);
        let mut ng = settings(false, false);
        ng.ngplus = true;

        assert_eq!(
            action(
                &any,
                &mut Splits::default(),
                TimerState::Running,
                &state(3, -1),
                &state(3, TITLE)
            ),
            Some(Action::Reset),
            "other categories reset on the title screen"
        );
        assert_eq!(
            action(
                &ng,
                &mut Splits::default(),
                TimerState::Running,
                &state(3, -1),
                &state(3, TITLE)
            ),
            None,
            "NG+ keeps running through the title screen"
        );
        for phase in [TimerState::Running, TimerState::Paused, TimerState::Ended] {
            assert_eq!(
                action(&ng, &mut Splits::default(), phase, &title, &new_game),
                Some(Action::Restart),
                "NG+ New Game restarts from {phase:?}"
            );
        }
        assert_eq!(
            action(
                &any,
                &mut Splits::default(),
                TimerState::Ended,
                &title,
                &new_game
            ),
            None,
            "other categories leave a finished run alone"
        );
        assert_eq!(
            action(
                &ng,
                &mut Splits::default(),
                TimerState::NotRunning,
                &title,
                &new_game
            ),
            Some(Action::Start)
        );
        ng.newgame = false;
        assert_eq!(
            action(
                &ng,
                &mut Splits::default(),
                TimerState::Running,
                &title,
                &new_game
            ),
            Some(Action::Reset),
            "without auto start, New Game only resets"
        );
    }

    #[test]
    fn ends_on_the_ruin_wrong_warp() {
        let mut s = settings(false, false);
        s.ruinwarp = true;
        assert!(
            should_split(&s, &mut Splits::default(), &at("door_to_archive"), &at("")),
            "door_to_archive clearing straight to nothing"
        );
        assert!(
            !should_split(
                &s,
                &mut Splits::default(),
                &at("door_to_archive"),
                &at("door_x")
            ),
            "door_to_archive changing to another door"
        );
        assert!(
            !should_split(&s, &mut Splits::default(), &at(""), &at("")),
            "only once"
        );
        s.ruinwarp = false;
        assert!(
            !should_split(&s, &mut Splits::default(), &at("door_to_archive"), &at("")),
            "setting off"
        );
    }

    /// The start and reset conditions are a hand port of `dolphin.asl`; keep them in step.
    #[test]
    fn start_matches_dolphin_asl() {
        let asl = include_str!("../dolphin.asl");
        assert!(asl.contains(&format!(
            "game.ReadValue(mem1 + 0x{:X}, out saveslot)",
            SAVE_SLOT - 0x8000_0000
        )));
        assert!(asl.contains(&format!(
            "current.newgame = current.level == {TITLE} && old.gamestate != {DINER} \
             && current.gamestate == {DINER} && current.saveslot == -1;"
        )));
        assert!(asl.contains("settings.Add(\"ngplus\", false,"));
        assert!(asl.contains("if (settings[\"ngplus\"]) return current.newgame;"));
        assert!(asl.contains("if (settings[\"newgame\"] && current.newgame) return true;"));
        assert!(
            asl.contains(&format!("return current.gamestate == {TITLE};")),
            "reset"
        );
        assert!(asl.contains(
            "settings[\"ruinwarp\"] && old.door == \"door_to_archive\" && current.door == \"\")"
        ));
    }

    /// A Story or Free Play state in this level, requesting `gamestate`.
    fn requesting(level: i32, gamestate: i32) -> Watched {
        Watched {
            gamestate,
            ..inside(level, "")
        }
    }

    fn run(s: &Settings, states: &[Watched]) -> Vec<Option<Action>> {
        let mut splits = Splits::default();
        states
            .windows(2)
            .map(|w| action(s, &mut splits, TimerState::Running, &w[0], &w[1]))
            .collect()
    }

    fn split_count(s: &Settings, states: &[Watched]) -> usize {
        run(s, states)
            .iter()
            .filter(|a| **a == Some(Action::Split))
            .count()
    }

    #[test]
    fn a_chapter_splits_once_when_its_level_ends() {
        let off = settings(false, false);
        // Negotiations_C ends, FailedNeg_Outro plays, then the status screen and the Diner.
        let vanilla = [
            requesting(4, -1),
            requesting(4, 5),
            requesting(5, -1),
            requesting(5, 6),
            requesting(6, -1),
            requesting(6, 123),
            requesting(123, -1),
        ];
        assert_eq!(
            run(&off, &vanilla),
            [Some(Action::Split), None, None, None, None, None]
        );
        // Straight to the status screen, as most chapters do.
        assert_eq!(
            split_count(&off, &[requesting(103, -1), requesting(103, 104)]),
            1
        );
        // Each visit splits again.
        let twice = [
            requesting(103, -1),
            requesting(103, 104),
            requesting(104, -1),
            requesting(123, -1),
            requesting(100, -1),
            requesting(103, 104),
        ];
        assert_eq!(split_count(&off, &twice), 2);
        // Levels within a chapter, the Diner, endings and the title do not split.
        for request in [3, 51, 84, 116, 123, TITLE] {
            assert_eq!(
                split_count(&off, &[requesting(2, -1), requesting(2, request)]),
                0,
                "{request}"
            );
        }
    }

    fn nocuts(state: Watched) -> Watched {
        Watched {
            status_skip: true,
            ..state
        }
    }

    #[test]
    fn nocuts_story_splits_the_chapters_it_completes() {
        let off = settings(false, false);
        // Rescue_Outro is requested; the hook completes Escape and the podrace and
        // loads Retake_Intro1 instead.
        let escape = [
            nocuts(requesting(20, -1)),
            nocuts(requesting(20, 21)),
            nocuts(requesting(20, 33)),
            nocuts(requesting(33, -1)),
            nocuts(requesting(33, -1)),
        ];
        assert_eq!(
            run(&off, &escape),
            [Some(Action::Split), Some(Action::Split), None, None]
        );
        // Jedi_Outro: Jedi Battle and Gunship.
        assert_eq!(
            split_count(
                &off,
                &[
                    nocuts(requesting(73, -1)),
                    nocuts(requesting(73, 74)),
                    nocuts(requesting(79, -1))
                ]
            ),
            2
        );
        // The Diner's Episode III door requests Dogfight_A, which the hook completes.
        assert_eq!(
            split_count(
                &off,
                &[nocuts(requesting(123, -1)), nocuts(requesting(123, 86))]
            ),
            1
        );
        // A chapter without a vehicle after it splits once.
        assert_eq!(
            split_count(
                &off,
                &[nocuts(requesting(10, -1)), nocuts(requesting(10, 12))]
            ),
            1
        );
        // Without Nocuts Noships, or in Free Play, vehicle chapters are played.
        assert_eq!(
            split_count(&off, &[requesting(20, -1), requesting(20, 21)]),
            1
        );
        assert_eq!(
            split_count(&off, &[requesting(123, -1), requesting(123, 86)]),
            0
        );
        let free_play = |state| Watched {
            free_play: 1,
            ..nocuts(state)
        };
        assert_eq!(
            split_count(
                &off,
                &[free_play(requesting(20, -1)), free_play(requesting(20, 22))]
            ),
            1
        );
    }

    #[test]
    fn queued_splits_are_dropped_when_the_run_stops() {
        let off = settings(false, false);
        let mut splits = Splits::default();
        let (old, cur) = (nocuts(requesting(20, -1)), nocuts(requesting(20, 21)));
        assert_eq!(
            action(&off, &mut splits, TimerState::Running, &old, &cur),
            Some(Action::Split)
        );
        assert_eq!(splits.pending, 1);
        assert_eq!(
            action(&off, &mut splits, TimerState::NotRunning, &cur, &cur),
            None
        );
        assert_eq!(splits.pending, 0);
    }

    #[test]
    fn statuses_and_outros_are_the_chapter_ends() {
        for &(first, status) in CHAPTERS {
            assert!(ends_chapter(status));
            assert!(!ends_chapter(first), "{first}");
        }
        for &outro in OUTROS {
            assert!(chapter_of(outro).is_some(), "{outro}");
            assert!(ends_chapter(outro));
        }
        for chapter in BEFORE_VEHICLE.iter().chain(VEHICLE_STARTS) {
            assert!(CHAPTERS.iter().any(|&(first, _)| first == *chapter));
        }
    }

    /// In Maul_F through door_8, with the last scene started.
    fn maul_room(scene: u32, scene_playing: u32, scene_music: bool) -> Watched {
        Watched {
            scene,
            scene_playing,
            scene_music,
            ..inside(49, "door_8")
        }
    }

    #[test]
    fn final_splits_come_when_the_boss_rooms_end_scene_starts() {
        let maul = settings(false, true);
        let idle = maul_room(0x8100_0000, 0, true);
        let ends =
            |old: &Watched, cur: &Watched| should_split(&maul, &mut Splits::default(), old, cur);
        assert!(
            ends(&idle, &maul_room(0x8100_1000, 1, true)),
            "a new scene with music"
        );
        assert!(
            ends(&idle, &maul_room(0x8100_1000, 0, true)),
            "Nocuts Noships ends it on its first frame"
        );
        assert!(
            ends(
                &maul_room(0x8100_1000, 0, true),
                &maul_room(0x8100_1000, 1, true)
            ),
            "the same scene playing again"
        );
        assert!(
            !ends(&idle, &maul_room(0x8100_1000, 1, false)),
            "a scene without music"
        );
        assert!(!ends(&idle, &idle), "no scene started");
        assert!(
            !ends(
                &maul_room(0x8100_1000, 1, true),
                &maul_room(0x8100_1000, 1, true)
            ),
            "a scene still playing"
        );
        let elsewhere = |level, name| Watched {
            level,
            door: door(name),
            ..maul_room(0x8100_1000, 1, true)
        };
        assert!(!ends(&idle, &elsewhere(49, "door_7")), "another room");
        assert!(!ends(&idle, &elsewhere(67, "door_8")), "Factory's door_8");
        assert!(
            !should_split(
                &settings(false, false),
                &mut Splits::default(),
                &idle,
                &maul_room(0x8100_1000, 1, true)
            ),
            "setting off"
        );

        let mut vader = settings(false, false);
        vader.vader = true;
        let fight = |scene| Watched {
            scene,
            scene_playing: 1,
            scene_music: true,
            ..inside(114, "door_fight")
        };
        assert!(should_split(
            &vader,
            &mut Splits::default(),
            &fight(0),
            &fight(0x8100_0000)
        ));
        let mut anh = settings(false, false);
        anh.anh = true;
        let room2 = |scene| Watched {
            scene,
            scene_playing: 1,
            scene_music: true,
            ..inside(121, "door_from_room2")
        };
        assert!(should_split(
            &anh,
            &mut Splits::default(),
            &room2(0),
            &room2(0x8100_0000)
        ));
    }

    /// The split conditions are a hand port of `dolphin.asl`; keep them in step.
    #[test]
    fn splits_match_dolphin_asl() {
        let asl = include_str!("../dolphin.asl");
        for (addr, read) in [
            (LEVEL, "level"),
            (GAMESTATE, "gamestate"),
            (FREE_PLAY, "freeplay"),
            (STATUS_SKIP_HOOK, "hook"),
            (SCENE_PLAYING, "sceneplaying"),
            (SCENE, "scene"),
        ] {
            let line = format!(
                "game.ReadValue(mem1 + 0x{:X}, out {read})",
                addr - 0x8000_0000
            );
            assert!(asl.contains(&line), "{line}");
        }
        let list = |name: &str, values: &[i32]| {
            let line = format!(
                "vars.{name} = new HashSet<int> {{ {} }};",
                values
                    .iter()
                    .map(|v| format!("{v}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            assert!(asl.contains(&line), "{line}");
        };
        list("Outros", OUTROS);
        list("VehicleStarts", VEHICLE_STARTS);
        list("BeforeVehicle", BEFORE_VEHICLE);
        for (setting, (chapter, door)) in
            [("maul", MAUL_END), ("vader", VADER_END), ("anh", ANH_END)]
        {
            let line = format!(
                "settings[\"{setting}\"] && vars.EndScene({chapter}, \"{}\")",
                names(&[door])[0]
            );
            assert!(asl.contains(&line), "{line}");
        }
        assert!(asl.contains(&format!("+ 0x{SCENE_HEADER:X}")));
        assert!(asl.contains(&format!("+ 0x{HEADER_MUSIC:X}")));
    }
}
