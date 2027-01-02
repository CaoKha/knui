//! What this terminal does on purpose, where Alacritty does something else or has no answer. The random
//! commands of `compare.rs` leave these out.

use knui_terminal::{
    Activity, Caret, Colour, LineId, Report, Screen, Size, Slot, Status, Style, Terminal, Text,
    Theme,
};

fn terminal(columns: u16, rows: u16, bytes: &str) -> Terminal {
    let mut terminal = Terminal::new(Size::new(columns, rows), 100, Theme::default());
    write(&mut terminal, bytes);
    terminal
}

fn write(terminal: &mut Terminal, bytes: &str) {
    let mut rest = bytes.as_bytes();
    while !rest.is_empty() {
        rest = terminal.write(rest);
    }
}

fn lines(terminal: &Terminal) -> Vec<String> {
    let top = terminal.top();
    let ids = (0..terminal.size().rows()).map(|row| LineId {
        number: top.number + u64::from(row),
        ..top
    });
    let line = |id| {
        let letters = terminal.line(id).expect("it is on the screen").letters();
        let text: String = letters
            .map(|letter| match letter.text {
                Text::Blank => " ".into(),
                Text::Letter(letter) => letter.to_string(),
                Text::Cluster(text) => text.into(),
            })
            .collect();
        text.trim_end().to_owned()
    };
    ids.map(line).collect()
}

fn answers(terminal: &mut Terminal) -> String {
    String::from_utf8(terminal.take_answers()).expect("answers are text")
}

/// The row and the column on the screen, from 0.
fn cursor(terminal: &Terminal) -> (u64, u16) {
    let (line, column) = terminal.cursor();
    (line.number - terminal.top().number, column)
}

/// Alacritty leaves the first line when the cursor is in the second.
#[test]
fn everything_above_the_cursor_goes() {
    assert_eq!(lines(&terminal(10, 3, "one\r\ntwo\x1b[1J")), ["", "", ""]);
}

/// Alacritty stops the whole program after 4096 of them.
#[test]
fn keyboard_modes_never_run_out() {
    let mut terminal = terminal(10, 3, &"\x1b[>1u".repeat(100_000));
    assert!(terminal.exact_keys());
    write(&mut terminal, "\x1b[<65000u\x1b[?u");
    assert_eq!(answers(&mut terminal), "\x1b[?0u");
}

/// Alacritty forgets the ones that are set without `>` when it is asked.
#[test]
fn keyboard_modes_can_be_changed_in_place() {
    let mut terminal = terminal(
        10,
        3,
        "\x1b[=1u\x1b[?u\x1b[>0u\x1b[?u\x1b[<u\x1b[?u\x1b[=1;3u\x1b[?u",
    );
    assert_eq!(answers(&mut terminal), "\x1b[?1u\x1b[?0u\x1b[?1u\x1b[?0u");
}

/// Alacritty says that it does all of the protocol, and then knui corrects it.
#[test]
fn only_known_keyboard_modes_are_promised() {
    let mut terminal = terminal(10, 3, "\x1b[>31u\x1b[?u");
    assert_eq!(answers(&mut terminal), "\x1b[?1u");
}

/// Alacritty also erases what is left of the cursor.
#[test]
fn deleting_more_than_there_is_keeps_the_start() {
    assert_eq!(
        lines(&terminal(10, 1, "0123456789\x1b[6G\x1b[8P")),
        ["01234"]
    );
}

/// Alacritty keeps the other half, which later damages the text next to it.
#[test]
fn half_a_wide_character_is_never_left() {
    for (bytes, line) in [
        ("日本\x1b[2G\x1b[X", "  本"),
        ("日本\r\x1b[P", " 本"),
        ("日本\x1b[2G\x1b[2P", ""),
        ("日本\x1b[2G\x1b[@", "   本"),
        ("日本\x1b[3G\x1b[1K", ""),
        ("日本\x1b[2Gab", " ab"),
        ("日本\x1b[4h\x1b[2Ga", " a 本"),
        ("abc日\x1b[4h\rx", "xabc"),
    ] {
        assert_eq!(lines(&terminal(5, 1, bytes)), [line], "{bytes:?}");
    }
}

/// Alacritty adds the start of the region again on each move.
#[test]
fn moves_stay_in_the_region_in_origin_mode() {
    let mut terminal = terminal(10, 9, "\x1b[3;7r\x1b[?6h\x1b[4;2H");
    assert_eq!(cursor(&terminal), (5, 1));
    for (bytes, place) in [
        ("\x1b[A", (4, 1)),
        ("\x1b[5G", (4, 4)),
        ("\x1b[9A", (2, 4)),
        ("\x1b[2E", (4, 0)),
        ("\x1b[9B", (6, 0)),
        ("\x1b[F", (5, 0)),
    ] {
        write(&mut terminal, bytes);
        assert_eq!(cursor(&terminal), place, "{bytes:?}");
    }
    // The row counts from the region too, or a program that goes back there ends up somewhere else.
    write(&mut terminal, "\x1b[6n");
    assert_eq!(answers(&mut terminal), "\x1b[4;1R");
    write(&mut terminal, "\x1b[9e");
    assert_eq!(cursor(&terminal), (6, 0));
}

#[test]
fn moves_stop_at_the_region_without_origin_mode() {
    let mut terminal = terminal(10, 6, "\x1b[2;5r\x1b[4;1H");
    assert_eq!(cursor(&terminal), (3, 0));
    for (bytes, place) in [
        ("\x1b[9A", (1, 0)),
        ("\x1b[9B", (4, 0)),
        ("\x1b[9F", (1, 0)),
        ("\x1b[9E", (4, 0)),
        ("\x1b[9e", (5, 0)),
        ("\x1b[1;1H\x1b[9B", (4, 0)),
        ("\x1b[6;1H\x1b[9A", (1, 0)),
    ] {
        write(&mut terminal, bytes);
        assert_eq!(cursor(&terminal), place, "{bytes:?}");
    }
}

#[test]
fn a_header_stays_when_the_cursor_moves_up_past_it() {
    let mut terminal = terminal(10, 5, "\x1b[H\x1b[2Jheader\x1b[2;5r\x1b[4;1H\x1b[9Atext\n");
    assert_eq!(lines(&terminal), ["header", "text", "", "", ""]);
    write(&mut terminal, "\x1b[r");
    assert_eq!(lines(&terminal), ["header", "text", "", "", ""]);
}

/// Alacritty takes one below the screen, and then nothing scrolls.
#[test]
fn a_region_that_cannot_scroll_is_ignored() {
    let one = lines(&terminal(
        10,
        3,
        "\x1b[3;9r\x1b[4;9r\x1b[2;2ra\r\nb\r\nc\r\nd",
    ));
    assert_eq!(one, ["b", "c", "d"]);
}

/// Alacritty goes back, and then the next letter still starts a new line.
#[test]
fn going_back_to_a_tab_makes_room_again() {
    assert_eq!(
        lines(&terminal(10, 2, "0123456789\x1b[Zx")),
        ["01234567x9", ""]
    );
}

/// Alacritty moves wide characters wrongly in this mode, so `compare.rs` leaves the command out there.
#[test]
fn a_letter_is_also_repeated_in_insert_mode() {
    assert_eq!(lines(&terminal(6, 1, "日b\x1b[4h\rx\x1b[2b")), ["xxx日b"]);
}

/// Alacritty remembers one empty line then, if there was no history yet.
#[test]
fn clearing_an_empty_screen_adds_nothing_to_the_history() {
    let terminal = terminal(10, 3, "\x1b[2J");
    assert_eq!(terminal.first(), terminal.top());
}

/// Alacritty writes each of them. Here only the history and the numbers of the lines differ from that.
#[test]
fn repeating_a_letter_very_often_takes_no_time() {
    for letter in ["x", "日"] {
        let often = |count| terminal(7, 3, &format!("ab{letter}\x1b[{count}b"));
        // 65520 fills whole lines of either.
        let (many, few) = (often(65_520), often(420));
        assert_eq!(lines(&many), lines(&few));
        assert_eq!(cursor(&many), cursor(&few));
    }
    for insert in ["", "\x1b[4h"] {
        let start = std::time::Instant::now();
        terminal(200, 50, &format!("{insert}x{}", "\x1b[65535b".repeat(1000)));
        assert!(start.elapsed().as_secs() < 5);
    }
}

/// Alacritty puts the tab in place of the space, and then the marks are on a tab.
#[test]
fn a_tab_leaves_a_space_with_marks_alone() {
    let terminal = terminal(10, 1, " \u{301}\r\tx");
    assert_eq!(lines(&terminal), [" \u{301}       x"]);
}

/// Alacritty does what came so far.
#[test]
fn a_cancelled_string_does_nothing() {
    for end in ['\x18', '\x1a'] {
        let terminal = terminal(10, 1, &format!("\x1b]4;1;#ff0000{end}a"));
        let red = Slot::Index(1);
        assert_eq!(terminal.colour(red), terminal.theme().colour(red));
        assert_eq!(lines(&terminal), ["a"]);
    }
}

/// Four times as many of them must not take sixteen times as long, as they do in Alacritty.
#[test]
fn bytes_that_are_not_text_take_no_time() {
    let start = std::time::Instant::now();
    let mut terminal = terminal(200, 50, "");
    for bad in [&b"\xff"[..], b"\xe9e", b"\xf0\x9f"] {
        assert_eq!(terminal.write(&bad.repeat(500_000)), b"");
    }
    assert!(start.elapsed().as_secs() < 5);
}

/// Alacritty knows the mode, but does nothing with it.
#[test]
fn a_line_feed_can_also_go_to_the_first_column() {
    assert_eq!(lines(&terminal(10, 2, "\x1b[20ha\nb")), ["a", "b"]);
}

/// Alacritty keeps them all, however many come.
#[test]
fn a_character_has_a_limited_number_of_marks() {
    let terminal = terminal(5, 1, &format!("a{}b", "\u{301}".repeat(100_000)));
    let [line] = &lines(&terminal)[..] else {
        panic!("there is one line");
    };
    assert!(line.len() < 70 && line.ends_with('b'));
}

/// Alacritty keeps the bytes back until the update ends, and then reads them all at once.
#[test]
fn an_update_stops_where_it_ends() {
    let mut terminal = terminal(10, 1, "old");
    let bytes = b"\x1b[?2026h\rnew\x1b[?2026lmore\x1b[?2026h!";
    let rest = terminal.write(bytes);
    assert_eq!(
        (rest, terminal.modes().updating),
        (&b"more\x1b[?2026h!"[..], false)
    );
    assert_eq!(lines(&terminal), ["new"]);
    assert_eq!(terminal.write(rest), b"");
    assert!(terminal.modes().updating);
}

#[test]
fn tput_init_brings_back_the_cursor_and_normal_arrow_keys() {
    let mut terminal = terminal(10, 3, "kept\x1b[?25l\x1b[?1h\x1b[3;4r");
    write(&mut terminal, "\x1b[!p");
    assert!(terminal.modes().cursor);
    assert!(!terminal.modes().application_cursor);
    assert_eq!(lines(&terminal)[0], "kept");
    write(&mut terminal, "\x1b[?25l\x1b[?1h");
    write(&mut terminal, "\x1b[!p\x1b[?3;4l\x1b[4l\x1b>");
    assert!(terminal.modes().cursor);
    assert!(!terminal.modes().application_cursor);
    assert_eq!(lines(&terminal), ["kept", "", ""]);
}

#[test]
fn tput_init_keeps_the_screen_and_cursor() {
    let terminal = terminal(10, 3, "one\r\n\x1b[!p\x1b[?3;4l\x1b[4l\x1b>");
    assert_eq!(lines(&terminal), ["one", "", ""]);
    assert_eq!(cursor(&terminal), (1, 0));
}

#[test]
fn mode_3_keeps_the_screen_cursor_and_scroll_region() {
    let mut terminal = terminal(10, 4, "top\r\nmid\r\nlow\r\nend\x1b[2;4r\x1b[2;1H");
    for bytes in ["\x1b[?3l", "\x1b[?3h", "\x1b[?3l"] {
        write(&mut terminal, bytes);
        assert_eq!(lines(&terminal), ["top", "mid", "low", "end"], "{bytes:?}");
        assert_eq!(cursor(&terminal), (1, 0), "{bytes:?}");
    }
    write(&mut terminal, "\x1b[S");
    assert_eq!(lines(&terminal), ["top", "low", "end", ""]);
}

#[test]
fn a_soft_reset_restores_the_pen_style() {
    let terminal = terminal(10, 3, "\x1b[1;31mA\x1b[!pX");
    let line = terminal.line(terminal.top()).expect("it is on the screen");
    let old = line.letters().next().expect("there is a letter");
    let new = line.letters().nth(1).expect("there is a letter");
    assert!(old.style.bold && old.style.foreground == Colour::Index(1));
    assert_eq!(new.style, Style::default());
}

#[test]
fn a_soft_reset_restores_the_character_sets() {
    for bytes in [
        "\x1b(0\x1b[!pq",
        "\x1b)0\x1b[!p\x0eq",
        "\x1b)0\x0e\x1b[!p\x1b)0q",
    ] {
        assert_eq!(lines(&terminal(10, 3, bytes))[0], "q", "{bytes:?}");
    }
}

#[test]
fn a_soft_reset_saves_the_cursor_at_home_without_attributes() {
    let mut terminal = terminal(10, 3, "\x1b[1;31m\x1b[3;4H\x1b7\x1b[!p\x1b8");
    assert_eq!(cursor(&terminal), (0, 0));
    write(&mut terminal, "X");
    let line = terminal.line(terminal.top()).expect("it is on the screen");
    let letter = line.letters().next().expect("there is a letter");
    assert_eq!(letter.style, Style::default());
}

#[test]
fn a_soft_reset_restores_the_caret_shape() {
    let terminal = terminal(10, 3, "\x1b[5 q\x1b[!p");
    assert_eq!(terminal.caret(), Caret::default());
}

#[test]
fn a_soft_reset_restores_the_ansi_palette() {
    let terminal = terminal(10, 3, "\x1b]4;1;#123456\x07\x1b]11;#654321\x07\x1b[!p");
    assert_eq!(
        terminal.colour(Slot::Index(1)),
        terminal.theme().colour(Slot::Index(1))
    );
    assert_eq!(terminal.colour(Slot::Background), [0x65, 0x43, 0x21]);
}

#[test]
fn a_soft_reset_keeps_the_new_line_mode() {
    let terminal = terminal(10, 3, "\x1b[20ha\x1b[!p\nb");
    assert_eq!(lines(&terminal), ["a", "b", ""]);
}

/// Alacritty doesn't know this mode.
#[test]
fn a_program_can_ask_for_its_size() {
    let mut terminal = terminal(20, 5, "\x1b[?2048h\x1b[?2048$p\x1b[?2048l\x1b[?2048$p");
    let expected = "\x1b[48;5;20;0;0t\x1b[?2048;1$y\x1b[?2048;2$y";
    assert_eq!(answers(&mut terminal), expected);
}

/// Styles and clusters that no cell has any more don't stay in memory, and the others keep theirs.
#[test]
fn a_screen_survives_any_number_of_styles_and_clusters() {
    let mut terminal = terminal(
        10,
        3,
        "bold é\u{301}日\u{308}\x1b[?1049h\x1b[3me\u{301}\x1b[?1049l\x1b[1;5H\x1b[1m\x1b7",
    );
    let before = letters(&terminal);
    for number in 0..200_000 {
        let [_, r, g, b] = u32::to_be_bytes(number);
        write(
            &mut terminal,
            &format!("\x1b[3H\x1b[38;2;{r};{g};{b}mx\u{301}"),
        );
    }
    assert_eq!(letters(&terminal), before);
    write(&mut terminal, "\x1b8!");
    let line = terminal.line(terminal.top()).expect("it is on the screen");
    let letter = line.letters().nth(4).expect("there are more");
    assert!(letter.style.bold && letter.text == Text::Letter('!'));
}

fn letters(terminal: &Terminal) -> Vec<String> {
    let line = terminal.line(terminal.top()).expect("it is on the screen");
    line.letters().map(|letter| format!("{letter:?}")).collect()
}

#[test]
fn a_line_keeps_its_name_when_it_scrolls() {
    let mut terminal = terminal(10, 3, "one\r\ntwo\r\nthree");
    let two = LineId {
        screen: Screen::Main,
        number: 1,
    };
    terminal.take_changes();
    write(&mut terminal, "\r\nfour");
    let changes = terminal.take_changes();
    assert_eq!(terminal.top(), two);
    // Only the new one.
    assert_eq!(changes.lines, [LineId { number: 3, ..two }]);
    write(&mut terminal, "\x1b[?1049h");
    assert_eq!(terminal.top().screen, Screen::Alternate);
    assert!(terminal.line(two).is_none());
    write(&mut terminal, "\x1b[?1049l");
    assert_eq!(terminal.top(), two);
}

#[test]
fn a_line_that_changes_and_goes_off_is_told_once() {
    let mut terminal = terminal(10, 3, "one\r\ntwo\r\nthree");
    let line = |number| LineId {
        screen: Screen::Main,
        number,
    };
    terminal.take_changes();
    write(
        &mut terminal,
        "\x1b[1;1HONE\x1b[3;1H\r\nfour\r\nfive\r\nsix\r\nseven",
    );
    let changes = terminal.take_changes();
    // The one that only moved isn't there, and `from` is for the ones that came and went.
    assert_eq!(changes.lines, [0, 4, 5, 6].map(line));
    assert_eq!((changes.from, changes.cleared), (line(0), false));
    write(&mut terminal, "\x1b[3J");
    let changes = terminal.take_changes();
    assert_eq!((changes.lines, changes.cleared), (vec![], true));
}

#[test]
fn a_question_for_a_colour_gets_the_one_that_shows() {
    let theme = Theme {
        background: [0x1e, 0x1e, 0x2e],
        ..Theme::default()
    };
    let mut terminal = Terminal::new(Size::new(10, 3), 100, theme);
    write(
        &mut terminal,
        "\x1b]11;?\x07\x1b]11;#ff8000\x07\x1b]11;?\x1b\\",
    );
    let expected = "\x1b]11;rgb:1e1e/1e1e/2e2e\x07\x1b]11;rgb:ffff/8080/0000\x1b\\";
    assert_eq!(answers(&mut terminal), expected);
}

/// Alacritty answers all of them, however many there are.
#[test]
fn one_command_asks_for_each_colour_once_at_most() {
    let mut terminal = terminal(10, 3, &format!("\x1b]4{}\x07", ";1;?".repeat(1000)));
    assert_eq!(answers(&mut terminal).matches("rgb:").count(), 256);
}

#[test]
fn a_title_is_told_once() {
    let mut terminal = terminal(10, 3, "\x1b]0;first\x07\x1b]2;a; b\u{85}é\x1b\\");
    assert_eq!(terminal.take_title().as_deref(), Some("a; bé"));
    assert_eq!(terminal.take_title(), None);
    write(&mut terminal, "\x1b]2\x07");
    assert_eq!(terminal.take_title(), None);
    write(&mut terminal, "\x1b]2;\x07");
    assert_eq!(terminal.take_title().as_deref(), Some(""));
    write(&mut terminal, &format!("\x1b]2;{}\x07", "é".repeat(5000)));
    assert_eq!(terminal.take_title(), Some("é".repeat(1024)));
}

#[test]
fn a_full_screen_program_gives_the_title_back() {
    let mut terminal = terminal(10, 3, "\x1b]2;my shell\x07");
    assert_eq!(terminal.take_title().as_deref(), Some("my shell"));
    write(
        &mut terminal,
        "\x1b[?1049h\x1b[22;0;0t\x1b]2;notes.txt - VIM\x07",
    );
    assert_eq!(terminal.take_title().as_deref(), Some("notes.txt - VIM"));
    write(&mut terminal, "\x1b[?1049l\x1b[23;0;0t");
    assert_eq!(terminal.take_title().as_deref(), Some("my shell"));
}

#[test]
fn saved_titles_come_back_in_order() {
    let mut terminal = terminal(10, 3, "\x1b]2;one\x07");
    assert_eq!(terminal.take_title().as_deref(), Some("one"));
    write(&mut terminal, "\x1b[23;0;0t");
    assert_eq!(terminal.take_title(), None);
    write(
        &mut terminal,
        "\x1b[22;0;0t\x1b]2;two\x07\x1b[22;0;0t\x1b]2;three\x07",
    );
    assert_eq!(terminal.take_title().as_deref(), Some("three"));
    write(&mut terminal, "\x1b[23;0;0t");
    assert_eq!(terminal.take_title().as_deref(), Some("two"));
    write(&mut terminal, "\x1b[23;0;0t");
    assert_eq!(terminal.take_title().as_deref(), Some("one"));
}

#[test]
fn restoring_a_title_saved_before_any_clears_it() {
    let mut terminal = terminal(10, 3, "\x1b[22;0;0t\x1b]2;VIM\x07");
    assert_eq!(terminal.take_title().as_deref(), Some("VIM"));
    write(&mut terminal, "\x1b[23;0;0t");
    assert_eq!(terminal.take_title().as_deref(), Some(""));
}

#[test]
fn saved_titles_are_limited() {
    let mut terminal = terminal(10, 3, "\x1b]2;base\x07");
    terminal.take_title();
    for _ in 0..10_000 {
        write(&mut terminal, "\x1b[22;0;0t\x1b]2;saved\x07");
        terminal.take_title();
    }
    let mut restored = 0;
    loop {
        write(&mut terminal, "\x1b[23;0;0t");
        if terminal.take_title().is_none() {
            break;
        }
        restored += 1;
        assert!(restored <= 256, "saved titles grew past the limit");
    }
    assert!(restored > 0);
}

#[test]
fn titles_survive_a_snapshot() {
    let mut nested = terminal(10, 3, "\x1b]2;one\x07");
    nested.take_title();
    write(
        &mut nested,
        "\x1b[22;0;0t\x1b]2;two\x07\x1b[22;0;0t\x1b]2;three\x07",
    );
    nested.take_title();
    let mut nested: Terminal =
        postcard::from_bytes(&postcard::to_stdvec(&nested).unwrap()).unwrap();
    write(&mut nested, "\x1b[23;0;0t");
    assert_eq!(nested.take_title().as_deref(), Some("two"));
    write(&mut nested, "\x1b[23;0;0t");
    assert_eq!(nested.take_title().as_deref(), Some("one"));

    let mut shell = terminal(10, 3, "\x1b]2;my shell\x07");
    assert_eq!(shell.take_title().as_deref(), Some("my shell"));
    let mut after: Terminal = postcard::from_bytes(&postcard::to_stdvec(&shell).unwrap()).unwrap();
    write(&mut after, "\x1b[22;0;0t\x1b]2;notes.txt - VIM\x07");
    assert_eq!(after.take_title().as_deref(), Some("notes.txt - VIM"));
    write(&mut after, "\x1b[23;0;0t");
    assert_eq!(after.take_title().as_deref(), Some("my shell"));
}

#[test]
fn a_program_reports_what_it_is_doing() {
    let says = |activity, app: Option<&str>, message: Option<&str>| {
        Some(Report::Status(Status {
            activity,
            app: app.map(str::to_owned),
            message: message.map(str::to_owned),
        }))
    };
    let status = |activity, app| says(activity, app, None);
    let long = format!("state=idle:app={}", "a".repeat(33));
    for (report, expected) in [
        (
            "state=working:app=claude-code:title=UnVu:progress=4",
            status(Activity::Working, Some("claude-code")),
        ),
        (
            "state=idle: state = blocked :kind=question",
            status(Activity::Blocked, None),
        ),
        ("app=:state=done", status(Activity::Done, None)),
        // "tests: still running", and then what is none.
        (
            "state=working:app=pi:msg=dGVzdHM6IHN0aWxsIHJ1bm5pbmc=",
            says(Activity::Working, Some("pi"), Some("tests: still running")),
        ),
        ("state=done:msg=still running", status(Activity::Done, None)),
        ("state=done:msg=", status(Activity::Done, None)),
        ("app=a b:state=error", status(Activity::Error, None)),
        (&long, None),
        ("state=done;junk", None),
        ("?;junk", None),
        ("state=clear", Some(Report::Cleared)),
        // About a part of its work.
        ("state=done:id=build", None),
        ("state=clear:id=build", None),
        ("state=sleeping", None),
        ("app=claude-code", None),
        ("", None),
    ] {
        let mut terminal = terminal(10, 3, &format!("\x1b]7501;{report}\x1b\\"));
        assert_eq!(terminal.take_report(), expected, "{report}");
        assert_eq!(answers(&mut terminal), "", "{report}");
    }
}

#[test]
fn the_last_report_that_makes_sense_counts() {
    let mut terminal = terminal(10, 3, "\x1b]7501;state=working\x07\x1b]7501;state=done\x07");
    write(&mut terminal, "\x1b]7501;state=working:id=part\x07");
    let done = Status {
        activity: Activity::Done,
        app: None,
        message: None,
    };
    assert_eq!(terminal.take_report(), Some(Report::Status(done)));
    assert_eq!(terminal.take_report(), None);
}
