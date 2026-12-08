state("podrace-emu") {}
state("podrace-dolphin") {}
state("Dolphin") {}
state("DolphinNoGUI") {}

startup {
    // Offset 0x1C holds the big-endian GameCube DVD magic.
    vars.FindMem1 = (Func<Process, IntPtr>)(process => process.MemoryPages(true)
        .FirstOrDefault(page => page.Type == MemPageType.MEM_MAPPED
            && (int)page.RegionSize == 0x2000000
            && process.ReadValue<uint>(page.BaseAddress + 0x1C) == 0x3D9F33C2)
        .BaseAddress);

    settings.Add("newgame", true, "Start on New Game");
    settings.Add("maul", true, "End on Darth Maul Outro (Any%)");
    settings.Add("room", false, "Split on every room (Any%)");
    settings.Add("vader", false, "End on Darth Vader Outro (All Minikits)");
    settings.Add("anh", false, "End on A New Hope Outro (100% NSR)");
    settings.Add("ngplus", false, "NG+: reset on New Game instead of the title screen");
    settings.Add("ruinwarp", false, "Split on Ruin wrong warps (NG+: to the Episode I and II Endings)");

    // Story chapters as level-table index ranges (the table at 0x801D68EC), each from its
    // _Intro to its _Status level. Room splits re-arm when the level moves to another chapter.
    var chapters = new int[][] {
        new[] { 0, 6 }, // Negotiations
        new[] { 7, 13 }, // Invasion
        new[] { 14, 22 }, // Escape
        new[] { 23, 32 }, // Podrace
        new[] { 33, 43 }, // Theed
        new[] { 44, 50 }, // Maul
        new[] { 52, 61 }, // Kamino
        new[] { 62, 71 }, // Factory
        new[] { 72, 75 }, // Jedi Battle
        new[] { 76, 78 }, // Gunship
        new[] { 79, 83 }, // Dooku
        new[] { 86, 87 }, // Dogfight
        new[] { 88, 97 }, // Chancellor
        new[] { 98, 99 }, // Grievous
        new[] { 100, 104 }, // Kashyyyk
        new[] { 105, 110 }, // Ruin
        new[] { 111, 115 }, // Vader
        new[] { 119, 122 }, // Bonus
    };
    vars.ChapterOf = (Func<int, int>)(level => {
        foreach (var c in chapters) if (level >= c[0] && level <= c[1]) return c[0];
        return -1;
    });

    // Room splits (Any%), each taken once per chapter visit: the chapter (its first level),
    // then entering ("in") or leaving ("out") a door in that chapter, or a level loading
    // (for rooms reached by more than one door or wrong warp, or with no usable door).
    // Chancellor rooms 3-7, Ruin's Temple_C, Vader_B/C and Maul_E (door_17 or the wrong warp)
    // are levels; door names repeat between levels, so doors only count in their own chapter.
    vars.Rooms = new string[] {
        "0 in door_to_hangar",
        "7 in door_into_ruins1",
        "7 in door_into_ruins2",
        "7 out door_into_ruins2",
        "7 in door_swamp",
        "14 in RescueA_RescueB",
        "14 in RescueB_RescueC",
        "14 in RescueC_RescueE",
        "33 in retakeA_retakeB",
        "33 in retakeB_retakeD",
        "33 in retakeD_retakeE",
        "33 in retakeE_retakeF",
        "33 in Palace_Hangar",
        "52 in door1in",
        "52 in door10out",
        "52 out door10out",
        "52 in door2corr",
        "52 in door_bossout",
        "62 in door_4",
        "62 in door_3in",
        "62 in door_5in",
        "62 in door_6in",
        "62 in door_8out",
        "76 in GunshipA_mid",
        "76 in GunshipA_B",
        "79 in door_main_in",
        "88 in door_grev",
        "88 level 89",
        "88 level 90",
        "88 level 91",
        "88 level 92",
        "88 level 93",
        "100 in door_to_beach",
        "100 in door_to_swamp",
        "100 in door_to_forest",
        "105 in door_to_inside",
        "105 level 109",
        "105 in door_to_control",
        "111 level 113",
        "111 level 114",
        "111 in door_fight",
        "44 in door_2",
        "44 in door_3",
        "44 level 48",
        "44 in door_8",
    };
    // The podrace lap door: its first two crossings split, the third rolls into the outro.
    vars.PodraceLapSplits = 2;

    // A chapter's level ends when the game requests its status level (each chapter's
    // last level above) or an outro level that only leads there.
    vars.Outros = new HashSet<int> { 5, 12, 21, 30, 31, 42, 59, 60, 74, 82, 95, 96 };
    vars.EndsChapter = (Func<int, bool>)(request => vars.Outros.Contains(request)
        || chapters.Any(c => c[1] == request));
    // Nocuts Noships' Story hook completes a vehicle chapter when its first level is
    // requested (PodRace_Arrival1, Gunship_A, Dogfight_A), and the one after Escape or
    // Jedi Battle along with that chapter.
    vars.VehicleStarts = new HashSet<int> { 23, 76, 86 };
    vars.BeforeVehicle = new HashSet<int> { 14, 72 };
}

init {
    vars.Taken = new HashSet<int>();
    vars.Laps = 0;
    vars.Ended = -1;
    vars.Pending = 0;
    vars.Mem1 = IntPtr.Zero;
    vars.NextScan = 0L;
    vars.HasSample = false;
}

update {
    IntPtr mem1 = vars.Mem1;
    if (mem1 == IntPtr.Zero) {
        long now = Stopwatch.GetTimestamp();
        if (now < vars.NextScan) return false;
        vars.NextScan = now + Stopwatch.Frequency;
        mem1 = ((Func<Process, IntPtr>)vars.FindMem1)(game);
        if (mem1 == IntPtr.Zero) return false;
        vars.Mem1 = mem1;
    }

    // level: the loaded level (a level-table index; 124 is the title). gamestate: the
    // level requested next (-1 for none), held through the fade out before it loads.
    // freeplay: 0 in Story. hook: the instruction Nocuts Noships' status screen skip
    // replaces with a branch. sceneplaying/scene: nonzero while a cutscene plays, then the
    // scene that started last (never cleared).
    int gamestate, level, saveslot, freeplay, hook, sceneplaying, scene;
    string door;
    if (game.ReadValue<uint>(mem1 + 0x1C) != 0x3D9F33C2
        || !game.ReadValue(mem1 + 0x4093B0, out gamestate)
        || !game.ReadValue(mem1 + 0x4093AC, out level)
        || !game.ReadValue(mem1 + 0x408234, out saveslot)
        || !game.ReadValue(mem1 + 0x4091F8, out freeplay)
        || !game.ReadValue(mem1 + 0xA170C, out hook)
        || !game.ReadValue(mem1 + 0x40AFAC, out sceneplaying)
        || !game.ReadValue(mem1 + 0x40AFB0, out scene)
        || !game.ReadString(mem1 + 0x1DC964, ReadStringType.ASCII, 16, out door)) {
        vars.Mem1 = IntPtr.Zero;
        vars.HasSample = false;
        return false;
    }

    Func<int, int> be = System.Net.IPAddress.NetworkToHostOrder;
    current.gamestate = be(gamestate);
    current.level = be(level);
    current.saveslot = be(saveslot);
    current.freeplay = be(freeplay);
    // An unconditional branch (`b`, primary opcode 18) instead of the retail load.
    current.statusskip = ((uint)be(hook) >> 26) == 18;
    current.sceneplaying = be(sceneplaying);
    current.scene = (uint)be(scene);
    current.door = door;
    // The scene's header (+0x8) names its own music track at +0x4, -1 for none.
    current.scenemusic = false;
    uint sceneAt = current.scene, header;
    short music;
    if (sceneAt >= 0x80000000 && sceneAt < 0x81800000
        && game.ReadValue(mem1 + (int)(sceneAt - 0x80000000 + 0x8), out header)) {
        header = (uint)be((int)header);
        if (header >= 0x80000000 && header < 0x81800000
            && game.ReadValue(mem1 + (int)(header - 0x80000000 + 0x4), out music))
            current.scenemusic = System.Net.IPAddress.NetworkToHostOrder(music) != -1;
    }

    // The first sample after attaching or reopening a game has no previous frame.
    if (!vars.HasSample) {
        vars.HasSample = true;
        vars.Taken.Clear();
        vars.Laps = 0;
        vars.Ended = -1;
        vars.Pending = 0;
        return false;
    }

    // The frame A is pressed on New Game: the title requests the Diner with no save slot.
    // (Loading a save also requests it from the title, but keeps its slot. The game's own
    // new-game flag at 0x409118 is cleared every frame by Nocuts Noships.)
    current.newgame = current.level == 124 && old.gamestate != 123 && current.gamestate == 123 && current.saveslot == -1;

    if (vars.ChapterOf(current.level) != vars.ChapterOf(old.level)) {
        vars.Taken.Clear();
        vars.Laps = 0;
        if (vars.Ended != vars.ChapterOf(current.level)) vars.Ended = -1;
    }
    // Splits still queued when a run stops are dropped.
    if (timer.CurrentPhase != TimerPhase.Running && timer.CurrentPhase != TimerPhase.Paused)
        vars.Pending = 0;

    // A cutscene started since the last update. Nocuts Noships ends a scene on its first
    // frame, so the playing flag may never be seen set; the scene pointer still changes.
    bool sceneStarted = (current.scene != old.scene && current.scene != 0)
        || (old.sceneplaying == 0 && current.sceneplaying != 0);
    // The end scene in a final boss room (its chapter and the door it is entered by): a
    // new scene with its own music.
    vars.EndScene = (Func<int, string, bool>)((chapter, endDoor) =>
        vars.ChapterOf(current.level) == chapter && current.door == endDoor
            && sceneStarted && current.scenemusic);
}

start {
    if (settings["newgame"] && current.newgame) return true;
}

split {
    // Chapter ends: one split per chapter visit, when its outro or status level is first
    // requested. Under Nocuts Noships in Story, the vehicle chapters it completes too.
    if (current.gamestate != old.gamestate) {
        int request = current.gamestate, ended = vars.ChapterOf(request);
        bool skipping = current.statusskip && current.freeplay == 0;
        if (skipping && vars.VehicleStarts.Contains(request)) {
            vars.Pending++;
        } else if (ended != -1 && vars.EndsChapter(request) && vars.Ended != ended) {
            vars.Ended = ended;
            vars.Pending += skipping && vars.BeforeVehicle.Contains(ended) ? 2 : 1;
        }
    }
    if (vars.Pending > 0) {
        vars.Pending--;
        return true;
    }
    if (settings["room"]) {
        if (vars.ChapterOf(current.level) == 23 && old.door != current.door && current.door == "door_B") {
            vars.Laps++;
            if (vars.Laps <= vars.PodraceLapSplits) return true;
        }
        int chapter = vars.ChapterOf(current.level), requested = vars.ChapterOf(current.gamestate);
        string[] rooms = vars.Rooms;
        for (int i = 0; i < rooms.Length; i++) {
            var room = rooms[i].Split(' ');
            int roomChapter = int.Parse(room[0]);
            bool here = roomChapter == chapter || roomChapter == requested;
            bool reached = room[1] == "level"
                ? current.level == int.Parse(room[2]) && old.level != current.level
                : here && old.door != current.door && (room[1] == "in" ? current.door : old.door) == room[2];
            if (reached && !vars.Taken.Contains(i)) {
                vars.Taken.Add(i);
                return true;
            }
        }
    }
    if (settings["maul"] && vars.EndScene(44, "door_8")) return true;
    if (settings["vader"] && vars.EndScene(111, "door_fight")) return true;
    if (settings["anh"] && vars.EndScene(119, "door_from_room2")) return true;
    // Only the NG+ Ruin wrong warps (to the Episode I and II endings) clear door_to_archive straight to nothing.
    if (settings["ruinwarp"] && old.door == "door_to_archive" && current.door == "") return true;
}

reset {
    // NG+ runs pass through the title screen; reset on the next New Game, and start then
    // runs in the same update. LiveSplit only runs reset while the timer is running or paused,
    // so a finished run needs a manual reset (the wasm also restarts it).
    if (settings["ngplus"]) return current.newgame;
    return current.gamestate == 124;
}

exit {
    timer.IsGameTimePaused = true;
}