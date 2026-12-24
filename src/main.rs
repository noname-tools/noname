//! The `noname` binary: the terminal event loop, rendering and slash-command handling on top of the `noname` library.

use noname::pal::*;
use noname::*;
use ratatui::prelude::*;
use ratatui::widgets::Paragraph;

mod ui;
use ui::*;

struct V1 {
    db: [f32; 3],
    lt: u64,
    sf: f32,
    /// The background, or the name of one that did not start, so it is not started again on every frame.
    bg: Option<Result<noname::bg::Bg, &'static str>>,
    sh: Sheet,
}

impl Clone for V1 {
    fn clone(&self) -> Self {
        V1 {
            db: self.db,
            lt: self.lt,
            sf: self.sf,
            bg: None,
            sh: Sheet::default(),
        }
    }
}

fn main() -> std::io::Result<()> {
    sys::live();
    pal::load();
    run(V1 {
        db: [0.0; 3],
        lt: 0,
        sf: 0.0,
        bg: None,
        sh: Sheet::default(),
    })
}

#[cfg(test)]
#[path = "scratch.rs"]
mod scratch;

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Vec<String> {
        urls(&Line::from(s.to_string()))
            .into_iter()
            .map(|x| x.2)
            .collect()
    }

    #[test]
    fn code_agents_join_the_agent_batch() {
        let t = |kind: u8, st: u8, t0: u64| Task {
            kind,
            st,
            t0,
            ..Task::default()
        };
        let ts = [
            t(4, 1, 10),
            t(4, 0, 10),
            t(4, 0, 11),
            t(0, 0, 10),
            t(4, 1, 5),
        ];
        let b = agent_batch(&ts);
        assert_eq!(b.len(), 3);
        assert_eq!(b.iter().filter(|x| x.st != 0).count(), 1);
        assert!(agent_batch(&[t(4, 1, 10)]).is_empty());
    }

    #[test]
    fn narrow_table_columns_do_not_crash() {
        // every short line: bars side by side, one column apart, at the start and at the end
        let cs = ['a', ' ', '\u{2502}'];
        for n in 0..3usize.pow(7) {
            let s: String = (0..7).map(|i| cs[n / 3usize.pow(i) % 3]).collect();
            for bl in [
                vec![Line::from(s.clone())],
                vec![Line::from(s.clone()), Line::from(format!("a{s}"))],
            ] {
                assert!(links(&bl, 0, bl.len(), 7).is_empty(), "{n}");
            }
        }
        // the link behind an empty column is still found at its place
        assert_eq!(
            urls(&Line::from("a \u{2502} \u{2502} https://example.com/a")),
            vec![(6, 27, "https://example.com/a".to_string())]
        );
    }

    #[test]
    fn finds_web_links() {
        assert_eq!(
            u("see https://example.com/a?b=1."),
            ["https://example.com/a?b=1"]
        );
        assert_eq!(
            u("[docs](https://example.com/x)"),
            ["https://example.com/x"]
        );
        assert_eq!(
            u("https://en.wikipedia.org/wiki/Rust_(language))"),
            ["https://en.wikipedia.org/wiki/Rust_(language)"]
        );
        assert_eq!(
            u("two: http://a.example/1 and <https://b.example/2>"),
            ["http://a.example/1", "https://b.example/2"]
        );
        assert!(u("no link, xhttps://nope.example and https://").is_empty());
        let l = Line::from(vec![Span::raw("  é "), Span::raw("https://example.com")]);
        assert_eq!(urls(&l)[0].0, 4);
    }

    /// Lines as the body draws assistant text: wrapped by wsegs at w - 2, two spaces in front.
    fn wrapped(s: &str, w: usize) -> Vec<Line<'static>> {
        noname::wsegs(&[(s.to_string(), Style::default())], w - 2)
            .into_iter()
            .map(|l| {
                let mut v = vec![Span::raw("  ")];
                v.extend(l);
                Line::from(v)
            })
            .collect()
    }

    #[test]
    fn wrapped_link_opens_whole() {
        let u = "https://github.com/noname-tools/noname/blob/main/src/main.rs?plain=1#L255";
        let bl = wrapped(&format!("see {u} for it."), 30);
        assert!(bl.len() >= 4);
        let l = links(&bl, 0, bl.len(), 30);
        assert!(l.len() >= 3, "{l:?}");
        assert!(l.iter().all(|x| x.3 == u), "{l:?}");
        // every piece sits on its own line, inside the text area
        let mut rows: Vec<usize> = l.iter().map(|x| x.0).collect();
        rows.dedup();
        assert_eq!(rows.len(), l.len());
        assert!(l.iter().all(|x| x.1 >= 2 && x.2 <= 30));
        // the window can start in the middle of the link
        let l2 = links(&bl, 2, bl.len(), 30);
        assert!(l2.iter().all(|x| x.3 != u));
    }

    #[test]
    fn wrapped_link_in_table_cell_opens_whole() {
        let u = "https://www.digitec.ch/de/s1/product/startech-com-server-rack-rails-serverschrank-zubehoer-14569487";
        let v = "https://example.com/b/a/long/path/that/goes/on/and/on/and/on/until/it/wraps";
        for w in [50, 60, 80, 120] {
            let s = format!(
                "| Modell | Preis |\n|---|---|\n| [Rails (UNIRAILS1UB)]({u}) | 30 |\n| {v} | x |"
            );
            let (bl, lk) = noname::mdl(&s, w, &mdt());
            let txt: String = bl
                .iter()
                .flat_map(|l| l.spans.iter().map(|x| x.content.to_string()))
                .collect();
            assert!(
                !txt.contains("digitec") && !txt.contains("]("),
                "w={w} {txt}"
            );
            assert!(lk.iter().any(|x| x.3 == u), "w={w} {lk:?}");
            let l = links(&bl, 0, bl.len(), w);
            let n = l.iter().filter(|x| x.3 == v).count();
            assert!(n >= if w < 80 { 2 } else { 1 }, "w={w} {l:?}");
            assert!(l.iter().all(|x| x.3 == v), "w={w} {l:?}");
        }
    }

    #[test]
    fn markdown_link_shows_label_only() {
        let u = "https://www.digitec.ch/de/s1/product/startech-2he-16688428";
        let (bl, l) = noname::mdl(
            &format!(
                "see [StarTech 2HE Rack-Schienen fuer den Serverschrank im Keller]({u}) and `[x](y)` here"
            ),
            30,
            &mdt(),
        );
        let txt: Vec<String> = bl
            .iter()
            .map(|l| l.spans.iter().map(|x| x.content.as_ref()).collect())
            .collect();
        assert!(txt.iter().all(|t| !t.contains("digitec")), "{txt:?}");
        assert!(txt.iter().any(|t| t.contains("[x](y)")), "{txt:?}");
        let p: Vec<_> = l.iter().filter(|x| x.3 == u).collect();
        assert!(p.len() >= 2, "{l:?} {txt:?}");
        let mut rows: Vec<usize> = p.iter().map(|x| x.0).collect();
        rows.dedup();
        assert_eq!(rows.len(), p.len());
    }

    #[test]
    fn link_in_wrapped_code_block_opens_whole() {
        let u = "https://example.com/a/very/long/path/that/keeps/going/until/it/wraps/index.html";
        for w in [30, 41, 60, 80] {
            let bl = noname::md(&format!("```\ncurl -L {u} -o out.html\n```"), w, &mdt());
            let l = links(&bl, 0, bl.len(), w);
            assert!(!l.is_empty(), "w={w} {l:?}");
            assert!(l.iter().all(|x| x.3 == u), "w={w} {l:?}");
            // the indented code keeps its indent on the wrapped parts too
            let bl = noname::md(&format!("```\n    x {u}\n```"), w, &mdt());
            let l = links(&bl, 0, bl.len(), w);
            assert!(!l.is_empty() && l.iter().all(|x| x.3 == u), "w={w} {l:?}");
        }
        // two code lines that only happen to fill the width are not joined
        let bl = noname::md("```\nhttps://a.example/xx\nyyyy\n```", 24, &mdt());
        let l = links(&bl, 0, bl.len(), 24);
        assert!(l.iter().all(|x| x.3 == "https://a.example/xx"), "{l:?}");
        // a blank code line (gutter only) before another code line must not overflow
        let bl = noname::md("```\nfn a() {}\n\nfn b() {}\n```", 40, &mdt());
        links(&bl, 0, bl.len(), 40);
    }

    #[test]
    fn finds_paths_that_exist() {
        let d = scratch::Scratch::new("paths");
        std::fs::create_dir_all(d.join("sub")).unwrap();
        std::fs::write(d.join("sub/a.rs"), "x").unwrap();
        let ds = d.path().to_string_lossy().to_string();
        let f = format!("{ds}/sub/a.rs");
        // a file, a file with a line, a folder, a folder in backticks with a dot after it
        assert_eq!(u(&format!("see {f}.")), std::slice::from_ref(&f));
        assert_eq!(u(&format!("at {f}:12:4,")), [format!("{f}:12:4")]);
        assert_eq!(u(&format!("({ds}/sub)")), [format!("{ds}/sub")]);
        assert_eq!(u(&format!("`{ds}/sub/`.")), [format!("{ds}/sub/")]);
        // names with spaces: the longest part that exists, also when a shorter part does
        std::fs::create_dir_all(d.join("my dir/Research - RAM 2026")).unwrap();
        let sp = format!("{ds}/my dir/Research - RAM 2026");
        assert_eq!(u(&format!("  {sp} and more")), std::slice::from_ref(&sp));
        assert_eq!(
            u(&format!("{ds}/sub and {ds}/sub")),
            [format!("{ds}/sub"), format!("{ds}/sub")]
        );
        // relative to the working folder (cargo test runs in the crate root)
        assert_eq!(
            u("edit src/main.rs and Cargo.toml"),
            ["src/main.rs", "Cargo.toml"]
        );
        // not a path: missing, plain words, mid-word, a url's own path
        assert!(u(&format!("{ds}/nope.rs and/or e.g. x{f}")).is_empty());
        assert_eq!(
            u("https://example.com/src/main.rs"),
            ["https://example.com/src/main.rs"]
        );
    }

    #[test]
    fn popups_leave_keys_to_open_dialogs() {
        let mut v = V1 {
            db: [0.0; 3],
            lt: 0,
            sf: 0.0,
            bg: None,
            sh: Sheet::default(),
        };
        let ke = |c| Ke::new(c, M::NONE);
        let qa = || noname::Qa {
            id: "q".into(),
            inp: serde_json::Value::Null,
            qs: vec![noname::Qq {
                q: "go?".into(),
                h: String::new(),
                opts: vec![("yes".into(), String::new()), ("no".into(), String::new())],
                multi: false,
            }],
            i: 0,
            sel: 0,
            pick: vec![false; 2],
            ans: vec![],
            plan: true,
            code: false,
            other: true,
        };
        for inp in ["/cl", "@sr"] {
            let mut a = App::new();
            a.inp = inp.into();
            a.cur = 3;
            a.fsug = vec!["src/".into()];
            assert!(!menu(&a).is_empty() || !atm(&a).is_empty(), "{inp}");
            assert!(v.key(&ke(K::Down), &mut a), "{inp}");
            a.qa = Some(qa());
            assert!(menu(&a).is_empty() && atm(&a).is_empty(), "{inp}");
            for k in [K::Up, K::Down, K::Enter] {
                assert!(!v.key(&ke(k), &mut a), "{inp} {k:?}");
            }
            v.key(&ke(K::Tab), &mut a);
            assert_eq!(a.inp, inp);
            a.qa = None;
            a.ask = Some(0);
            assert!(!v.key(&ke(K::Enter), &mut a), "{inp}");
            assert_eq!(a.inp, inp);
        }
    }

    #[test]
    fn an_open_window_gets_tab_and_right() {
        let mut v = V1 {
            db: [0.0; 3],
            lt: 0,
            sf: 0.0,
            bg: None,
            sh: Sheet::default(),
        };
        let d = std::path::Path::new("/nowhere");
        for k in [K::Tab, K::Right] {
            let mut a = App::new();
            a.prm = Some(noname::perms::Panel::open(0, d, d));
            a.sug = Some("a suggestion".into());
            assert!(!v.key(&Ke::new(k, M::NONE), &mut a), "{k:?}");
            a.key(Ke::new(k, M::NONE));
            assert_eq!(a.prm.as_ref().map(|p| p.tab), Some(1), "{k:?}");
            assert_eq!(a.inp, "");
        }
    }

    #[test]
    fn esc_closes_the_slash_menu_without_stopping_the_turn() {
        let mut v = V1 {
            db: [0.0; 3],
            lt: 0,
            sf: 0.0,
            bg: None,
            sh: Sheet::default(),
        };
        let mut a = App::new();
        a.busy = true;
        a.inp = "/mo".into();
        a.cur = 3;
        assert!(!menu(&a).is_empty());
        assert!(v.key(&Ke::new(K::Esc, M::NONE), &mut a));
        assert!(a.busy);
        assert_eq!(a.inp, "/mo");
        assert!(menu(&a).is_empty());
        a.inp = "/m".into();
        assert!(!menu(&a).is_empty());
    }

    #[test]
    fn enter_on_a_bare_slash_runs_nothing() {
        let mut v = V1 {
            db: [0.0; 3],
            lt: 0,
            sf: 0.0,
            bg: None,
            sh: Sheet::default(),
        };
        let mut a = App::new();
        a.inp = "/".into();
        a.cur = 1;
        assert!(!menu(&a).is_empty());
        assert!(v.key(&Ke::new(K::Enter, M::NONE), &mut a));
        assert_eq!(a.inp, "/");
        assert!(a.ext.is_none() && !a.busy);
        assert!(!menu(&a).is_empty());
    }

    #[test]
    fn line_numbers_split_off() {
        assert_eq!(noname::sys::split_line("a/b.rs:12"), ("a/b.rs", "12"));
        assert_eq!(noname::sys::split_line("a/b.rs:12:4"), ("a/b.rs", "12"));
        assert_eq!(noname::sys::split_line("a/b.rs"), ("a/b.rs", ""));
        assert_eq!(noname::sys::split_line("C:/x"), ("C:/x", ""));
    }

    #[test]
    fn short_links_are_not_joined() {
        // the link ends at the edge but the next line is a new word at another column
        let bl = vec![Line::from("ab https://a.example/x"), Line::from("cd more")];
        assert_eq!(
            links(&bl, 0, 2, 22)
                .iter()
                .map(|x| x.3.as_str())
                .collect::<Vec<_>>(),
            ["https://a.example/x"]
        );
        // a link that does not reach the edge stays on its line
        let bl = vec![Line::from("  https://a.example/x"), Line::from("  more")];
        assert_eq!(
            links(&bl, 0, 2, 30)
                .iter()
                .map(|x| x.3.as_str())
                .collect::<Vec<_>>(),
            ["https://a.example/x"]
        );
    }
}

#[cfg(test)]
mod fit_tests {
    use super::*;

    fn panel(n: usize, sel: usize) -> Vec<Line<'static>> {
        let mut v = vec![Line::from("title")];
        for i in 0..n {
            v.push(Line::from(vec![
                Span::raw(if i == sel { "› " } else { "  " }),
                Span::raw(format!("row {i}")),
            ]));
        }
        v.push(Line::default());
        v
    }

    fn text(v: &[Line]) -> Vec<String> {
        v.iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect()
    }

    #[test]
    fn panel_that_fits_is_unchanged() {
        assert_eq!(fit_panel(panel(5, 2), 10).len(), 7);
    }

    #[test]
    fn selected_row_stays_visible() {
        for h in 1..12 {
            for sel in 0..15 {
                let o = text(&fit_panel(panel(15, sel), h));
                assert_eq!(o.len(), h);
                assert!(
                    o.iter().any(|l| l == &format!("› row {sel}")),
                    "h {h} sel {sel}: {o:?}"
                );
            }
        }
    }

    #[test]
    fn arrows_count_hidden_rows() {
        let o = text(&fit_panel(panel(15, 7), 5));
        let up: usize = o[0]
            .trim()
            .trim_start_matches("↑ ")
            .trim_end_matches(" more")
            .parse()
            .unwrap();
        let down: usize = o[4]
            .trim()
            .trim_start_matches("↓ ")
            .trim_end_matches(" more")
            .parse()
            .unwrap();
        // 17 lines in all: the 3 shown rows plus what the arrows stand for
        assert_eq!(up + 3 + down, 17);
    }
}

#[cfg(test)]
mod bench {
    use super::*;
    use ratatui::backend::TestBackend;

    /// Average time to draw one frame of a session with `turns` question and answer pairs.
    fn frame_cost(turns: usize) -> std::time::Duration {
        let mut a = App::new();
        let reply = "Here is the plan:\n\n1. read the **config** and `parse` it\n2. keep the [docs](https://example.com) open\n\n```rust\nfn main() {\n    println!(\"hello\");\n}\n```\n\n| step | time |\n|---|---:|\n| build | 12s |\n| test | 3s |\n\nA longer paragraph that wraps over several lines so the wrapper has some work to do, with a path like src/main.rs:12 in it.";
        for i in 0..turns {
            a.bs.push(B::U(format!("question {i}"), "12:00".into()));
            a.bs.push(B::Th("thinking about it".into()));
            a.bs.push(B::T(reply.into()));
        }
        let mut v = V1 {
            db: [0.0; 3],
            lt: 0,
            sf: 0.0,
            bg: None,
            sh: Sheet::default(),
        };
        let mut term = ratatui::Terminal::new(TestBackend::new(200, 50))
            .expect("the test backend cannot fail");
        let frames = 60;
        let t0 = std::time::Instant::now();
        for _ in 0..frames {
            a.t += 1;
            term.draw(|f| v.draw(f, &a))
                .expect("the test backend cannot fail");
        }
        t0.elapsed() / frames
    }

    /// Prints the frame cost for short and long sessions; run with
    /// `cargo test --release --bin noname bench -- --ignored --nocapture`.
    #[test]
    #[ignore = "timing, not a check"]
    // lint-allow(test-without-assertion): a manual benchmark that prints timings; frame times depend on the machine, so there is nothing stable to assert
    fn frame_cost_by_session_length() {
        for n in [10, 100, 500, 1000, 12_500] {
            eprintln!("{n:>5} turns: {:?} per frame", frame_cost(n));
        }
    }
}
