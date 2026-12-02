//! Checks observable behavior of original Rust APIs against generated C# bindings.
//! This is test-only and runs in the isolated neutral fixture workspace.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

const RUST_ORACLE: &str = r#"
use std::fmt::Display;

fn csv<T: Display>(items: impl IntoIterator<Item = T>) -> String {
    items.into_iter().map(|value| value.to_string()).collect::<Vec<_>>().join(",")
}
fn main() {
    for text in ["", "v", "value"] {
        demo::observe_samples(text, !text.is_empty(), |label, event| {
            let read = match event { demo::SampleEvent::Flag(view) => view.enabled().to_string(), _ => "none".into() };
            let ids = match event {
                demo::SampleEvent::Flag(view) => format!("{}/{}", usize::from(view.index().get()), view.optional_index().get()
                    .map_or_else(|| "none".into(), |n| usize::from(n).to_string())),
                _ => "absent".into(),
            };
            println!("observed={label}/{}/{read}/{ids}", event.has_flag());
            println!("event-reading={:?}", event.as_reading().map(|r| r.value));
            let count = match event { demo::SampleEvent::Backup(backup) => Some(backup.item_count()), _ => None };
            println!("event-count={count:?}");
            struct Seen(usize);
            impl<'a> demo::BackupVisitor<'a> for Seen {
                fn seen(&mut self, _: demo::SampleEvent<'a>) { self.0 += 1; }
            }
            struct Repeat(usize);
            impl<'a> demo::BackupVisitor<'a> for Repeat {
                fn repeat(&mut self, _: demo::SampleEvent<'a>) { self.0 += 1; }
            }
            let walked = if let demo::SampleEvent::Backup(backup) = event {
                let (mut seen, mut repeat) = (Seen(0), Repeat(0));
                demo::inspect_backup(&mut seen, backup);
                demo::inspect_backup(&mut repeat, backup);
                Some((seen.0, repeat.0))
            } else { None };
            println!("event-walk={walked:?}");
            let projected = if let demo::SampleEvent::Backup(backup) = event {
                let (mut seen, mut repeat) = (Seen(0), Repeat(0));
                demo::inspect_items(&mut seen, &backup.items);
                demo::inspect_items(&mut repeat, &backup.items);
                Some((seen.0, repeat.0))
            } else { None };
            println!("field-walk={projected:?}");
            let bytes = match event {
                demo::SampleEvent::Window(summary) => Some(&summary.data),
                demo::SampleEvent::Reading(reading) => Some(&reading.bytes),
                _ => None,
            };
            let walked = bytes.map(|field| {
                let mut seen = Seen(0);
                demo::inspect_bytes(&mut seen, field);
                seen.0
            });
            println!("bytes-walk={walked:?}");
            let markers = match event {
                demo::SampleEvent::Backup(backup) => backup.markers.as_ref(),
                _ => None,
            };
            let count = markers.map(|values| {
                let mut seen = Seen(0);
                demo::inspect_markers(&mut seen, values);
                seen.0
            });
            println!("marker-walk={count:?}");
            for index in [0, 1, 2, usize::MAX] {
                let batch = match event {
                    demo::SampleEvent::Backup(backup) => backup.batches.as_ref().and_then(|batches| batches.get(index)),
                    _ => None,
                };
                let count = batch.map(|batch| {
                    let mut seen = Seen(0);
                    demo::inspect_batch(&mut seen, batch);
                    seen.0
                });
                println!("indexed-walk={count:?}");
            }
        });
    }
    for value in [0, 0x41, 0xd7ff, 0xd800, 0xdfff, 0xe000, 0x1f980, 0x10ffff, 0x110000, u32::MAX] {
        let result = char::from_u32(value).map(demo::echo_scalar);
        println!("scalar={}", result.map_or_else(|| "error".into(), |c| u32::from(c).to_string()));
    }
    for (values, fallback) in [(vec![], None), (vec![], Some('🦀')), (vec!['A', '🦀'], Some('Z'))] {
        let result = demo::first_scalar(&values, fallback);
        println!("first-scalar={}", result.map_or_else(|| "none".into(), |c| u32::from(c).to_string()));
    }
    let mut repo = demo::open(".").expect("native Repo");
    for seed in [-2, -1, 0, 7] {
        for route in 0..3 {
            let counter = match route {
                0 => Ok(Some(demo::seeded_counter(seed).doubled())),
                1 => demo::checked_counter(seed).map(|c| c.map(demo::SampleCounter::doubled)),
                _ => demo::checked_counter(seed).map(|c| c.map(demo::SampleCounter::reversed)),
            };
            match counter {
                Ok(Some(c)) => {
                    let start = c.counter_read();
                    let add = c.count_forward(3).unwrap();
                    assert!(c.count_forward(-1).is_err());
                    println!("configured={start}/{add}/{}", c.counter_read());
                }
                Ok(None) => println!("configured=none"),
                Err(_) => println!("configured=error"),
            }
        }
    }
    for setting in 0..3 {
        for offset in [0, 1, 4] {
            let mode = match setting { 0 => None, 1 => Some(demo::mode::Mode::Read), _ => Some(demo::mode::Mode::Write) };
            let c = demo::seeded_counter(4).doubled();
            let text = match c.sample_label(&[offset], mode, &[0, 255, 128]) {
                Ok(Some(label)) => format!("{}/{}", label.text, csv(label.data)),
                Ok(None) => "none".into(),
                Err(_) => "error".into(),
            };
            println!("configured-label={text}");
        }
    }
    // Distinct array elements provide stable, distinct addresses even for the zero-sized fixture handle.
    let owners = [(demo::open(".").unwrap(), 0u32), (demo::open("second").unwrap(), 1u32)];
    owners[0].0.mark_pair_owner();
    for (first, last) in [(0, 1), (1, 0), (0, 0)] {
        let (first, last) = (&owners[first].0, &owners[last].0);
        for (left, right) in [(1, 2), (0, 2), (1, 0)] { for tag in 0..4 {
            let expected = (|| Some(match tag {
                0 => demo::PairView::Left(first.find(left)?, &[0, 255]),
                1 => demo::PairView::Both { left: first.find(left)?, right: last.find(right)?, caption: "café", extra: Some(3) },
                2 => demo::PairView::Twins(first.find(left)?, last.find(right)?),
                _ => demo::PairView::Empty,
            }))();
            let event = expected.map_or_else(|| "error".into(), |view| match view.into_event() {
                demo::Event::Opened(n) => n.to_string(),
                demo::Event::Renamed { from, to } => format!("{from}/{to}"),
                demo::Event::Closed => "closed".into(),
                _ => unreachable!(),
            });
            println!("pair-event={event}");
            println!("pair-view={}", expected.map_or_else(|| "error".into(), |view| view.score().to_string()));
        }}
    }
    for key in [None, Some(0), Some(1), Some(2), Some(3), Some(4)] {
        for back in [false, true] { for stop in [false, true] {
            let item = key.and_then(|k| repo.find(k));
            let mut tape = match (key, &item) {
                (None, _) => repo.tape(), (_, Some(i)) => i.tape(),
                _ => { println!("tape=error/"); continue; }
            };
            let mut values = Vec::new();
            let traversal = if back {
                tape.latest().map(|it| it.map(|mut it| it.all(|row| {
                    values.push(row.map_or_else(|e| format!("!{e}"), |r| format!("{}:{}", r.value, r.bytes[0]))); !stop
                })))
            } else {
                tape.samples().map(|it| it.map(|mut it| it.all(|row| {
                    values.push(row.map_or_else(|e| format!("!{e}"), |r| format!("{}:{}", r.text, r.data[0]))); !stop
                })))
            };
            let outcome = match traversal { Err(_) => "error", Ok(None) => "none", Ok(Some(true)) => "done", Ok(Some(false)) => "stop" };
            println!("tape={outcome}/{}", values.join("|"));
        }}
    }
    for stop in [false, true] {
        let shelf = repo.shelf().unwrap();
        let mut rows = if stop { shelf.fragile() } else { shelf.rows() }.unwrap();
        let mut strings = Vec::new();
        let done = rows.all(|row| { strings.push(row.map_or_else(|e| e.to_string(), |r| r.contents.names[0].clone())); !stop });
        println!("shelf={done}/{}", strings.join("|"));
    }
    assert!(repo.shelf().unwrap().unavailable().is_err());
    assert!(repo.shelf().is_err());
    assert!(repo.shelf().is_ok());
    for stop in [false, true] {
        let shelf = repo.shelf().unwrap();
        let mut rows = shelf.rows().unwrap().tail().unwrap();
        let mut labels = Vec::new();
        let done = rows.all(|row| { labels.push(row.map_or_else(|e| e.to_string(), |r| r.contents.names[0].clone())); !stop });
        println!("tail={done}/{}", labels.join("|"));
    }
    assert!(repo.shelf().unwrap().fragile().unwrap().tail().is_err());
    assert_eq!(repo.visit_shelf_unavailable_tail(), 77);
    for (bytes, tail) in [&[0xff, 0, 7][..], &[], b"!invalid", &[0xdd]].into_iter().flat_map(|b| [(b, false), (b, true)]) {
        for stop in [false, true] {
            let shelf = repo.shelf().unwrap();
            let outcome = match shelf.matching(bytes).and_then(|rows| if tail { rows.tail() } else { Ok(rows) }) {
                Err(_) => "error".into(),
                Ok(mut rows) => {
                    let mut labels = Vec::new();
                    let done = rows.all(|row| { labels.push(row.unwrap().contents.names[0].clone()); !stop });
                    format!("{done}/{}", labels.join("|"))
                }
            };
            println!("matching={outcome}");
        }
    }
    for mode in 0..5 {
        let weight = repo.weight(11);
        for variant in 0..3 {
            let factory = || match variant {
                0 => repo.sample_entry(mode), 1 => repo.weighted_entry(mode, None), _ => repo.weighted_entry(mode, Some(&weight)),
            };
            let score = factory().and_then(|entry| entry.map(|e| e.magnitude()).transpose());
            println!("entry-score={}", match score { Ok(Some(v)) => v.to_string(), Ok(None) => "none".into(), Err(_) => "error".into() });
            for suffix in [None, Some(""), Some("μ/é")] {
                let labels = factory().and_then(|entry| entry.map(|e| e.labels(suffix.map(str::to_owned))).transpose());
                println!("entry-labels={}", match labels { Ok(Some(v)) => v.names.join("|"), Ok(None) => "none".into(), Err(_) => "error".into() });
            }
        }
    }
    for id in [1, 2, 3, 5, 7] { for reverse in [false, true] {
        let item = repo.find(id).unwrap();
        let observed = {
            let mut journal = <demo::Journal as Default>::default();
            let outcome = if reverse { item.survey().reverse(&mut journal) } else { item.survey().forward(&mut journal) };
            outcome.map_or_else(|_| "error".to_owned(), |()| journal.rows.join("|"))
        };
        println!("survey={observed}/{}", repo.survey_drop_size());
    }}
    for key in [0, 2, 5] { for value in [0, 3, 8] { for slot in [false, true] { for scale in [false, true] {
        let observed = repo.find(key).ok_or(()).and_then(|item| {
            let result = if scale { item.scale_sample(demo::Bits(value)) } else { item.with_sample(demo::Bits(value)) };
            result.map(|built| built.sample(slot).map(|v| v.0)).map_err(|_| ())
        });
        let show = match observed { Ok(Some(v)) => v.to_string(), Ok(None) => "none".into(), Err(()) => "error".into() };
        let original = repo.find(key).and_then(|item| item.sample(true).map(|v| v.0));
        println!("built-sample={show}/{}",original.map_or_else(|| "missing".into(), |v| v.to_string()));
    }}}}
    for value in [0, 2, 7] {
        let made = demo::prepare_draft(value).map(demo::Repo::from);
        println!("draft={}/{}", made.is_ok(), repo.draft_trace());
        for (path, enabled) in [("", false), (".", false), ("étude", true)] {
            let made = demo::TicketDraft::build(demo::Bits(value), path, demo::builder::Options::new().toggle(enabled)).map(demo::Repo::from);
            println!("draft-build={}/{}", made.is_ok(), made.as_ref().unwrap_or(&repo).draft_trace());
        }
    }
    for (route, seeds) in [(0, vec![]), (1, vec![]), (2, vec![]), (2, vec![3,13,8]), (2, vec![23]), (2, vec![8,99])] {
        let settings = if route == 2 { 0..9 } else { 0..1 };
        for (setting, limit) in settings.flat_map(|setting| [0,1,2].map(|limit| (setting, limit))) {
            if seeds.contains(&99) && (limit != 1 || !matches!(setting, 0 | 3 | 5 | 8)) { continue; }
            let keyed = repo.find(2).unwrap();
            let shelf = match route { 0 => repo.catalog(), 1 => keyed.catalog(), _ => repo.catalog_for(seeds.iter().copied().map(demo::Bits)) };
            let shelf = match setting {
                0 => shelf, 1 => shelf.backwards(),
                2 => shelf.reverse_if(None), 3 => shelf.reverse_if(Some(false)), 4 => shelf.reverse_if(Some(true)),
                5 => shelf.select_mode(demo::mode::Mode::Read), 6 => shelf.select_mode(demo::mode::Mode::Write),
                7 => shelf.select_mode(demo::mode::Mode::Admin()), _ => shelf.omit([demo::Bits(13), demo::Bits(5)]),
            };
            let mut rows = Vec::new();
            let state = match shelf.read_all() {
                Err(_) => "open-error",
                Ok(mut iter) => if iter.all(|r| {
                    rows.push(r.map_or_else(|e| format!("!{e}"), |r| r.into_contents().names[0].clone()));
                    limit == 0 || rows.len() < limit
                }) { "done" } else { "stop" }
            };
            println!("catalog={state}/{}", rows.join("|"));
        }
    }
    for seeds in [vec![], vec![3,13,5,8], vec![23], vec![7,99]] {
        for backwards in [false,true] { for getter in 0..3 { for limit in [0,1,3] {
            if seeds.contains(&99) && (backwards || limit!=1) { continue; }
            let shelf=repo.catalog_for(seeds.iter().copied().map(demo::Bits));
            let shelf=if backwards { shelf.backwards() } else { shelf };
            let mut rows=Vec::new();
            let state=(|| {
                for row in shelf.read_all()? {
                    let value=match row {
                        Err(e)=>format!("!{e}"),
                        Ok(row)=>match getter {
                            0=>row.piece().id().to_string(),
                            1=>row.checked_piece()?.id().to_string(),
                            _=>format!("[{}]",row.pieces().map(|x|x.id().to_string()).collect::<Vec<_>>().join(",")),
                        },
                    };
                    rows.push(value);
                    if limit!=0 && rows.len()==limit { return Ok("stop"); }
                }
                Ok::<_,std::io::Error>("done")
            })().unwrap_or("error");
            println!("walk-keys={state}/{}",rows.join("|"));
        }}}
    }
    for (seeds, limit) in [(vec![], 0), (vec![0, 13, 3, 5], 0), (vec![7, 99], 1), (vec![23], 0)] {
        for checked in [false, true] {
            let mut rows = Vec::new();
            let outcome = (|| {
                for item in repo.catalog_for(seeds.iter().copied().map(demo::Bits)).read_all()? {
                    rows.push(match item {
                        Err(e) => format!("!{e}"),
                        Ok(item) if checked => item.checked_number()?.map_or_else(|| "-".into(), |v| v.to_string()),
                        Ok(item) => item.number().to_string(),
                    });
                    if limit != 0 && rows.len() == limit { return Ok("stop"); }
                }
                Ok::<_, std::io::Error>("done")
            })().unwrap_or("error");
            println!("scalar={outcome}/{}", rows.join("|"));
        }
    }
    for (seeds, limit) in [(vec![], 0), (vec![0, 13, 3, 5], 0), (vec![7, 99], 1), (vec![23], 0)] {
        for skip in [None, Some(13), Some(5), Some(0)] {
            let mut seen = Vec::new();
            let mut rows = Vec::new();
            let outcome = (|| {
                let shelf = repo.catalog_for(seeds.iter().copied().map(demo::Bits));
                for item in shelf.retaining(|n| { seen.push(n.to_string()); Some(*n) != skip })? {
                    rows.push(match item {
                        Err(e) => format!("!{e}"),
                        Ok(item) => item.checked_number()?.map_or_else(|| "-".into(), |v| v.to_string()),
                    });
                    if limit != 0 && rows.len() == limit { return Ok("stop"); }
                }
                Ok::<_, std::io::Error>("done")
            })().unwrap_or("error");
            println!("predicate={outcome}/{}/{}", seen.join(","), rows.join("|"));
        }
    }
    let mut kept = Vec::new();
    let mut first = Vec::new();
    let shelf = repo.catalog_for([demo::Bits(7), demo::Bits(9)]);
    for item in shelf.retain_first_if(|bytes| { first.extend_from_slice(bytes); false }).unwrap() {
        kept.push(item.unwrap().number());
    }
    println!("first-predicate={first:?}/{kept:?}");
    for (seed, select, offset) in [(2, 4, 0), (3, 2, 1), (2, 7, 0), (99, 2, 0), (1, 2, 8), (3, 2, 9)] {
        let shown = repo.worksheet(seed).and_then(|mut state| Ok(state.choose(select)?.preview(offset)?.map(<[u8]>::to_vec)));
        println!("preview={}/{}", shown.map_or_else(|_| "error".into(), |v| v.map_or_else(|| "-".into(), |b| b.iter().map(|byte| format!("{byte:02X}")).collect::<String>())), repo.worksheet_trace());
    }
    for (seed, from, advance, at) in [(3, 0, 1, 0), (2, 1, 0, 1), (3, 1, 3, 0), (3, 7, 0, 0)] {
        let shown = repo.worksheet(seed).and_then(|mut s| Ok(s.marks_from(from)?.advance(advance)?.peek(at)));
        println!("peek={}/{}", shown.map_or_else(|_| "error".into(), |v| v.map_or_else(|| "-".into(), |b| b.to_string())), repo.worksheet_trace());
    }
    for keyed in [false,true] { for seed in [0,3,99] { for value in [0,5,7] { for edit in 0..3 {
        let outcome=(|| {
            let parent = if keyed { Some(repo.find(seed).ok_or(())?) } else { None };
            let mut sheet = if let Some(item)=&parent { item.worksheet() } else { repo.worksheet(seed) }.map_err(|_| ())?;
            let selected = match edit {
                0 => &mut sheet, 1 => sheet.choose(value).map_err(|_| ())?,
                _ => sheet.adopt(&repo.find(value).ok_or(())?).map_err(|_| ())?,
            };
            selected.seal().map(|item| item.id()).map_err(|_| ())
        })();
        let shown=outcome.map_or_else(|()|"error".to_owned(),|id|id.to_string());
        println!("worksheet={shown}/{}",repo.worksheet_trace());
    }}}}
    for keyed in [false, true] { for seed in [0, 3, 99] { for offset in [0_u8, 1, 4] {
        for start in [None, Some(0_u8), Some(1), Some(4)] { for advance in [false, true] {
            if !keyed && start.is_some() && !advance { continue; } // Ordinary member owns that name.
            let outcome = (|| {
                let parent = if keyed { Some(repo.find(seed).ok_or(())?) } else { None };
                let mut sheet = if let Some(item) = &parent { item.worksheet() } else { repo.worksheet(seed) }.map_err(|_| ())?;
                let mut marks = if let Some(i) = start { sheet.marks_from(i).map_err(|_| ())? } else { sheet.marks() };
                let selected = if advance { marks.advance(offset).map_err(|_| ())? } else { &mut marks };
                selected.read_mark().map(|item| item.id()).map_err(|_| ())
            })();
            let shown = outcome.map_or_else(|()| "error".to_owned(), |id| id.to_string());
            println!("marks={shown}/{}", repo.worksheet_trace());
        }}
    }}}
    for keyed in [false, true] { for seed in [0, 3, 4, 99] { for peer in [0, 2, 7] { for setting in 0..5 {
        if !keyed && setting >= 3 { continue; } // The ordinary repository method has precedence.
        let result = (|| {
            let parent = if keyed { Some(repo.find(seed).ok_or(())?) } else { None };
            let mut sheet = if let Some(item) = &parent { item.worksheet() } else { repo.worksheet(seed) }.map_err(|_| ())?;
            let selected = match setting {
                0 => &mut sheet,
                1 | 2 => sheet.adjust(|b| { b.select(setting == 2); }),
                _ => sheet.adjust(|b| { b.tally((setting == 4).then_some(true)); }),
            };
            let other = repo.find(peer).ok_or(())?;
            selected.read_peer(&other).map(|v| v.number).map_err(|_| ())
        })();
        println!("peer-record={}/{}", result.map_or_else(|()| "error".into(), |v| v.to_string()), repo.worksheet_trace());
    }}}}
    for keyed in [false, true] { for seed in [0, 2, 5, 99] { for mode in 0..6 {
        let result = (|| {
            let parent = if keyed { Some(repo.find(seed).ok_or(())?) } else { None };
            let mut sheet = if let Some(item) = &parent { item.worksheet() } else { repo.worksheet(seed) }.map_err(|_| ())?;
            if mode < 3 {
                let enabled = [None, Some(false), Some(true)][mode];
                Ok(if sheet.contains_mark(&[1, 3, 255], enabled) { "yes" } else { "no" }.into())
            } else {
                sheet.remaining([0, 4, 7][mode-3]).map(|v| v.map_or_else(|| "none".into(), |n| n.to_string())).map_err(|_| ())
            }
        })();
        println!("scalar-query={}/{}", result.unwrap_or_else(|()| "error".into()), repo.worksheet_trace());
    }}}
    for key in [0, 2, 9] { for rounds in [0, 1, 2, 3, 4] { for mode in 0..4 {
        let answer = repo.find(key).ok_or(()).and_then(|item| {
            item.review_branch(rounds, &mut |builder| match mode {
                0 => builder, 1 => builder.mark(7), 2 => builder.weigh(None),
                _ => builder.weigh(Some(demo::PlainInspection { number: 5 })),
            }).map(|b| b.value()).map_err(|_| ())
        });
        println!("branch-adjust={}/{}", answer.map_or_else(|()| "error".into(), |n| n.to_string()), repo.worksheet_trace());
    }}}
    let captured = repo.config();
    let original = captured.serial();
    let fresh = repo.config();
    println!("view={}/{}/{}", captured.serial() == original, fresh.serial() != original, captured.depth());
    for _ in 0..3 {
        println!("checked-view={}", match repo.checked_config() {
            Ok(Some(cfg)) => cfg.depth().to_string(), Ok(None) => "none".into(), Err(_) => "error".into(),
        });
    }
    let seed = demo::Level::default();
    for input in [None, Some(&seed)] {
        let mut state = repo.reading_log(input);
        let first = repo.record_reading(&mut state, 11).unwrap();
        assert!(repo.record_reading(&mut state, -4).is_err());
        let second = repo.record_reading(&mut state, 8).unwrap();
        let mut nested = repo.reading_log(None);
        println!("ledger={first}/{second}/{}/{}", repo.record_reading(&mut nested, 2).unwrap(), repo.readings_total(&mut state));
    }
    let settings = repo.settings().unwrap();
    println!("settings={}", settings.active());
    println!("settings_enabled={}", settings.enable(true).active());
    let level = demo::Level::default();
    println!("level={}", level.current());
    println!("raised={}", level.increment(4).current());
    for newest in [false, true] {
        let packet = repo.packet(newest);
        println!("deref={}", repo.page_value(&packet));
        for counts in [repo.count_map(newest), repo.totals(newest).counts] {
            let mut entries = counts.into_iter().map(|(k,v)| format!("{k}={v}")).collect::<Vec<_>>();
            entries.sort();
            println!("hash={}", entries.join("|"));
        }
    }
    for mode in 0..4 {
        let selected = repo.select_level(mode).map(|item| item.map(|item| item.finish().current()));
        println!("selection={}", match selected { Ok(Some(n)) => n.to_string(), Ok(None) => "none".into(), Err(_) => "error".into() });
        println!("inspection={:?}", repo.inspect(mode).answer());
    }
    println!("plain={}", repo.plain_inspection().number);
    for n in [-17, 0, i32::MAX] {
        let scale = repo.scale(n);
        println!("scale={},{}", scale.raw_level(), scale.next_level());
    }
    for mode in 0..3 {
        let value = match repo.take_mark(mode) {
            Ok(Some(mark)) => format!("{}|{}|{}", csv(mark.octets()), mark.label().unwrap_or("-"), mark.raw_level()),
            Ok(None) => "none".into(), Err(_) => "error".into(),
        };
        println!("mark={value}");
    }
    for text in ["", "échelle", "invalid"] {
        let value = match repo.mark_for_text(text) {
            Ok(Some(mark)) => csv(mark.octets()), Ok(None) => "none".into(), Err(_) => "error".into(),
        };
        println!("text_mark={value}/{}", repo.optional_mark(text).is_some());
    }
    for mode in 0..4 {
        let result = match repo.calibration(mode) {
            Ok(Some(data)) => {
                let reading = |r: &demo::gauges::Reading| format!("{}:{}:{}", r.value, csv(&r.bytes), r.note.as_deref().unwrap_or("-"));
                let readings = data.readings.iter().map(reading).collect::<Vec<_>>().join("/");
                let selected = data.selected.as_ref().map_or_else(|| "-".into(), reading);
                let pairs = data.pairs.iter().map(|(key, bytes)| format!("{key}={}", csv(bytes))).collect::<Vec<_>>().join("/");
                format!("{}|{}|{}|{}|{readings}|{selected}|{pairs}", data.number, data.caption.as_deref().unwrap_or("-"), csv(&data.bytes), repo.verify_calibration(&data))
            },
            Ok(None) => "none".to_owned(), Err(_) => "error".to_owned(),
        };
        println!("calibration={result}");
    }
    let mut calibrated = repo.calibration(2).unwrap().unwrap().rewind();
    for step in [5, u32::MAX, 11] {
        calibrated = calibrated.advance(step);
        println!("advanced={}:{}:{}", calibrated.number, repo.verify_calibration(&calibrated), csv(&calibrated.bytes));
    }
    let mut counter = repo.counter(19);
    println!("step={},{}", counter.step(), counter.step());
    counter.reset();
    println!("reset={}", counter.step());
    for empty in [true, false] {
        let readings = repo.readings(empty);
        let rows = readings.rows().iter().map(|r|
            format!("{}:{}:{}", r.value, csv(&r.bytes), r.note.as_deref().unwrap_or("-"))).collect::<Vec<_>>();
        println!("rows={}", rows.join("|"));
        println!("optional_rows={:?}", readings.maybe_rows().map(|v| v.len()));
        println!("require_rows={}", readings.require_rows().is_ok());
        let first = readings.first_owned();
        drop(readings);
        println!("first_owned={}", first.map_or_else(|| "-".into(), |r| format!("{}:{}", r.value, csv(&r.bytes))));
    }
    let (batch, present) = demo::reading_batch();
    println!("batch={},{}", batch[0].value, present);
    for overlay in [None, Some(""), Some("süd/leaf")] {
        let locator = demo::Locator { anchor: "café".as_ref(), overlay: overlay.map(std::path::Path::new),
            roots: ["beta", "a"].map(std::path::PathBuf::from).to_vec(), flag: overlay.is_some() };
        println!("locator={}", demo::read_locator(locator));
    }
    for reject in [false, true] {
        let pair = demo::Slots { left: demo::Level::default().increment(2), right: demo::Level::default().increment(7) };
        let out = demo::read_slots(pair, 3, reject);
        println!("slots={}", out.map_or_else(|_| "error".into(), |n| n.to_string()));
    }
    for number in [0, 15, u32::MAX] {
        let value = demo::Entry::measured(number, &repo).map(|entry| (entry.name, entry.bits.0));
        println!("entry={}", value.map_or_else(|_| "error".into(), |(name, bits)| format!("{name}/{bits}")));
    }
    for extra in [0, 1] {
        println!("finished={}", demo::Level::default().increment(extra).finish().is_ok());
    }
    demo::Level::default().discard();
    for (id, limit) in [(1, 0), (2, 0), (7, 0), (7, 2), (99, 1)] {
        let item = repo.find(id).unwrap();
        let mut rows = Vec::new();
        let complete = item.maybe_measurements().map(|mut iter| iter.all(|result| {
            let row = match result {
                Ok(demo::Measurement::Reading { id, text }) => format!("{id}/{text}"),
                Ok(demo::Measurement::Bytes((a,b))) => format!("{a:?}/{b:?}"),
                Err(err) => err.to_string(),
            };
            rows.push(row); limit == 0 || rows.len() != limit
        }));
        println!("measurements={complete:?}/{}", rows.join(";"));
    }
    for (guard, limit) in [(false, 0), (false, 2), (true, 1)] {
        let mut packets = Vec::new();
        let done = demo::packet_labels(guard).all(|v| {
            packets.push(v.as_encoded_bytes().to_vec());
            limit == 0 || packets.len() != limit
        });
        println!("packets={done}/{packets:?}");
    }
    for (empty, limit) in [(false, 0), (false, 1), (true, 0)] {
        let mut packets = Vec::new();
        let readings = repo.readings(empty);
        let limited = readings.packets_up_to(1).map(<[u8]>::to_vec).collect::<Vec<_>>();
        let done = readings.packets().all(|v| {
            packets.push(v.to_vec()); limit == 0 || packets.len() != limit
        });
        drop(readings);
        println!("slices={done}/{packets:?}/{limited:?}");
    }
    let first = repo.weight(9);
    let second = repo.maybe_weight(2);
    let absent = repo.maybe_weight(0);
    for (left, right, reject) in [(absent.as_ref(), None, false), (Some(&first), None, false),
        (None, second.as_ref(), false), (Some(&first), second.as_ref(), false), (Some(&first), Some(&first), false),
        (Some(&first), second.as_ref(), true)] {
        let output = repo.weighted(left, right, reject).map_or_else(|_| "error".to_owned(), |v| v.to_string());
        println!("weighted={output}");
    }
    println!("weight={}", repo.required_weight(&first));
    let mut ledger = repo.ledger();
    for _ in 0..3 {
        let outcome = if repo.update_ledger(&mut ledger).is_ok() { "ok" } else { "error" };
        println!("ledger={outcome}|{}", ledger.total());
    }
    let mut branch = demo::Branch::new();
    let first = Clone::clone(branch.select(false));
    let child = Clone::clone(branch.select(true));
    println!("selected={}|{}|{}", branch.value(), first.value(), child.value());
    drop(branch);
    println!("detached_selection={}", child.with_value(92).value());
    for bytes in [&[][..], &[0, 255], &[128, 0], &[1]] {
        let value = demo::OpaqueSmallValue::try_from(bytes).map(|v| demo::parsed_total(&v));
        println!("parsed={}", value.map_or_else(|_| "error".to_owned(), |v| v.to_string()));
    }
    let item = repo.find(7).expect("first item");
    println!("keyed_sum={}", demo::sum_items(&item, repo.find(13).expect("second item")));
    println!("keyed_missing={}", repo.find(0).is_none());
    println!("keyed_path={}", demo::PathOptions::from_item(item).base_path.display());
    println!("smallvec={}", csv(repo.differential_small_numbers()));
    println!("btree={}", csv(repo.differential_sorted_numbers()));
    let map = repo.differential_map_paths();
    let entries = map.into_iter().map(|(key, paths)| {
        format!("{key}:{}", paths.iter().map(|path| path.to_string_lossy()).collect::<Vec<_>>().join(","))
    }).collect::<Vec<_>>();
    println!("map={}", entries.join(";"));
    for input in [None, Some(0), Some(4096), Some(usize::MAX)] {
        println!("optional_size={:?}", repo.differential_optional_size(input));
    }
    for input in [None, Some(""), Some("café/leaf")] {
        let paths = repo.differential_paths(demo::PathOptions { base_path: "base".into(), index_output: input.map(Into::into) });
        let output = paths.index_output.map_or_else(|| "none".to_owned(), |p| format!("some({})", p.display()));
        println!("path_fields={}|{output}", paths.base_path.display());
        let path = repo.differential_optional_path(input.map(std::path::PathBuf::from));
        println!("optional_path={}", path.map_or_else(|| "none".to_owned(), |p| format!("some({})", p.display())));
    }
    for options in [demo::PathOptions::temporary(), demo::PathOptions::indexed("café")] {
        for prefer_index in [false, true] {
            println!("chosen_path={}", options.index_or_base(prefer_index, &options).display());
        }
        let options = repo.differential_paths(options);
        let index = options.index_output.map_or_else(|| "none".to_owned(), |p| p.display().to_string());
        println!("factory={}|{index}", options.base_path.display());
    }
    for mode in [demo::mode::Mode::Read, demo::mode::Mode::Write, demo::mode::Mode::Admin()] {
        println!("mode_label={}", mode.label());
        for value in [None, Some(false), Some(true)] {
            println!("mode_enabled={}", mode.enabled(value));
        }
    }
    for label in [demo::Label { text: "", data: &[] }, demo::Label { text: "café", data: &[0, 0xff, 0x80] }] {
        let direct = demo::echo_label(label);
        println!("label={}|{}", direct.text, csv(direct.data.iter().copied()));
        let optional = demo::optional_label(Some(direct)).unwrap();
        println!("some_label={}|{}", optional.text, csv(optional.data.iter().copied()));
    }
    println!("absent_label={}", demo::optional_label(None).is_none());
    let first = demo::Label { text: "naïve", data: &[0, 255] };
    let second = demo::named_into_label(demo::Label { text: "", data: &[128, 0] });
    println!("named_label={}|{}", second.text, csv(second.data.iter().copied()));
    println!("into_labels={}", csv(demo::combine_into_labels(first, second, "prefix")));
    for nanos in [-1_000_000_000_i64, -250_000_000, -100, 0, 100, 2_123_456_700] {
        let time = demo::time_from_nanos(nanos);
        let record = demo::file_times(demo::FileTimes { modified: Some(time), samples: vec![time] });
        let modified = demo::nanos_from_time(record.modified).unwrap();
        let sample = demo::nanos_from_time(record.samples.first().copied()).unwrap();
        println!("time={},{}|{modified}|{sample}", nanos.div_euclid(1_000_000_000), nanos.rem_euclid(1_000_000_000));
    }
    let empty = demo::file_times(demo::FileTimes { modified: None, samples: vec![] });
    println!("time_none={}", empty.modified.is_none() && demo::nanos_from_time(None).is_none());
    let half_open = repo.differential_range(12..3);
    println!("range={}..{}", half_open.start, half_open.end);
    let envelope = repo.differential_range_envelope_default();
    let optional = envelope.optional.expect("optional range");
    println!("range_record={}..{}|{}..{}", envelope.current.start, envelope.current.end, optional.start, optional.end);
    for mask in [0, 1, 0x101, 0x8000_0000] {
        println!("flags={}", repo.differential_flags(mask).bits());
    }
    let flags = repo.differential_flag_record();
    println!("flag_record={}|{}|{}", flags.signature.bits(), flags.signed_mask.unwrap().bits(), repo.differential_borrowed_flags().bits());
    println!("nonzero={}", repo.differential_nonzero_count().get());
    println!("optional={}", repo.differential_maybe_nonzero().map_or_else(|| "none".to_owned(), |value| value.get().to_string()));
    let record = repo.differential_small_record();
    println!("record={}|{}|{}", record.count.get(), csv(record.ranks.into_iter().map(|value| value.get())), csv(record.words));
    println!("osbytes={}", repo.differential_native_name().as_encoded_bytes().iter().map(|byte| format!("{byte:02X}")).collect::<String>());
    #[cfg(windows)]
    let native_names = {
        use std::os::windows::ffi::OsStringExt;
        [vec![], vec![0, 0x41, 0xFEFF], vec![0xD83D, 0xDE80], vec![0xD800, 0x61, 0xDC00]].map(|w| std::ffi::OsString::from_wide(&w))
    };
    #[cfg(not(windows))]
    let samples = [vec![], vec![0, 65, 0xFF], "🚀".as_bytes().to_vec(), vec![0xED, 0xA0, 0x80]];
    #[cfg(any(unix, target_os = "wasi"))]
    let native_names = {
        #[cfg(unix)]
        use std::os::unix::ffi::OsStringExt;
        #[cfg(target_os = "wasi")]
        use std::os::wasi::ffi::OsStringExt;
        samples.map(std::ffi::OsString::from_vec)
    };
    #[cfg(any(unix, windows, target_os = "wasi"))]
    for name in &native_names {
        println!("native_units={}", repo.native_units(name).iter().map(|byte| format!("{byte:02X}")).collect::<String>());
    }
    #[cfg(not(any(unix, windows, target_os = "wasi")))]
    for bytes in samples {
        match std::str::from_utf8(&bytes) {
            Ok(text) => println!("native_units={}", repo.native_units(std::ffi::OsStr::new(text)).iter().map(|byte| format!("{byte:02X}")).collect::<String>()),
            Err(_) => println!("native_units=error"),
        }
    }
    for bytes in [&[][..], &[0xff], &[0, 1], &[0, 1, 0xff, 0x80, 0]] {
        println!("reader_tail={}", demo::after_prefix(bytes).map_or_else(|_| "error".to_owned(), csv));
        println!("reader_pair={}", csv(repo.read_pair(&[0xff, 0][..], bytes).unwrap()));
    }
    println!("error={}", if repo.differential_failure().is_err() { "expected" } else { "missing" });
    let original = repo.shared_token();
    let copy = std::sync::Arc::clone(&original);
    println!("shared_before={}", repo.differential_token_count(&copy));
    drop(original);
    println!("shared_after={}", repo.differential_token_count(&copy));
    for mode in 0..3 {
        let outcome = match repo.optional_token(mode) {
            Ok(Some(token)) => demo::shared_token_count(&token).to_string(),
            Ok(None) => "none".to_owned(),
            Err(_) => "error".to_owned(),
        };
        println!("optional_service={outcome}");
    }
    let from_config = repo.config().settings(true);
    for (key, arg) in [(0, 0), (1, 1), (2, 2), (1, 9)] {
        let result = repo.find(key).ok_or_else(|| std::io::Error::other("unknown item"))
            .and_then(|item| item.optional_token(arg, 2, 3, 4));
        let outcome = match result {
            Ok(Some(token)) => demo::shared_token_count(&token).to_string(),
            Ok(None) => "none".to_owned(),
            Err(_) => "error".to_owned(),
        };
        println!("item_token={outcome}");
    }
    for (key, arg) in [(0, 0), (1, 1), (2, 2), (1, 9)] {
        let result = repo.find(key).ok_or_else(|| std::io::Error::other("unknown item"))
            .and_then(|item| item.open_repo(arg, 4));
        let state = match result { Ok(Some(_)) => "some", Ok(None) => "none", Err(_) => "error" };
        println!("item_repo={state}");
    }
    for mode in 0..6 {
        use demo::builder::{Options, keeps_even, keeps_odd, pair_rule, zero_rule};
        let mut left = Options::new().toggle(mode != 3);
        let mut other = Options::new();
        other.change_rule(keeps_odd);
        match mode {
            0 => left = left.choose_rule(|_| false, "go".into()),
            1 => left = left.choose_rule(keeps_even, "go".into()),
            2 => left.change_rule(|_| true),
            3 | 4 => left.revise(|s| s.choose_rule(|_| false, "go".into())),
            _ => left.transform(|s| s.choose_rule(keeps_even, "go".into())),
        }
        let saved: Vec<_> = [0,3,4].into_iter().map(|n| (u8::from(left.accepts(n)),u8::from(other.accepts(n)))).collect();
        left.decide_empty(zero_rule); let zero=left.value(); left.decide_pair(pair_rule); let pair=left.value();
        other.decide_empty(|| false); let no=other.value(); other.decide_pair(|_,_| false);
        println!("stored={saved:?}/{zero}/{pair}/{no}/{}",other.value());
    }
    let mut editable = demo::builder::Options::new();
    editable.revise(|s| s.toggle(true));
    println!("revise-skipped={}", editable.value());
    editable.transform(|s| s.from_path("go".into(), true));
    println!("transform-pair={}", editable.value());
    editable.revise(|s| s.toggle(false));
    editable.transform(|s| s.flipped());
    println!("revise-after={}/{}", editable.value(), editable.revise_with_flipped());
    for (present, fail) in [(false, false), (true, false), (true, true)] {
        let result = demo::builder::Options::new().toggle(present).into_optional_repo(fail);
        let state = match result { Ok(Some(_)) => "some", Ok(None) => "none", Err(_) => "error" };
        println!("moved_repo={state}");
        println!("free_repo={}", demo::repo(present).is_some());
    }
    for sample in [vec![], vec![0, 0xff, 0x80, 1], "café".as_bytes().to_vec()] {
        let mut input = sample.clone();
        let copied = demo::view_octets(input.as_slice()).to_vec();
        input.fill(42);
        println!("octets={}", copied.iter().map(|b| format!("{b:02X}")).collect::<String>());
        let result = repo.join_octets(&[9_u8][..], sample.as_slice());
        println!("join_octets={}", result.map_or_else(|_| "error".to_owned(), |bytes| bytes.iter().map(|b| format!("{b:02X}")).collect()));
    }
    let first = Clone::clone(repo.borrowed_options());
    for mode in 0..3 {
        let result = repo.window_pair(&[0, 255, 128], mode);
        println!("window={}", match result {
            Ok(Some((original, opaque))) => format!("{}|{}", csv(original.iter().copied()), csv(demo::schema::Key::from(opaque).as_ref().iter().copied())),
            Ok(None) => "none".into(), Err(_) => "error".into(),
        });
    }
    for input in [&[][..], &[7, 0][..], &[255][..]] {
        let workspace = <demo::Journal as Default>::default();
        let report = demo::Window::from_workspace(input, &workspace, demo::Backup::default()).locate();
        println!("local_field={}/{}/{}/{}", report.flag, report.view.has_marker(), report.data.len(), report.listing.contents.entries.len());
    }
    let second = Clone::clone(repo.borrowed_options());
    for mode in 0..3 {
        let value = match repo.small_value(mode) {
            Ok(Some(value)) => csv(demo::schema::Key::from(Clone::clone(value)).as_ref().iter().copied()),
            Ok(None) => "none".to_owned(),
            Err(_) => "error".to_owned(),
        };
        println!("borrowed_bytes={value}");
    }
    let (borrowed, moved) = repo.small_pair();
    let borrowed_bytes = demo::schema::Key::from(borrowed.cloned().unwrap());
    let moved_bytes = demo::schema::Key::from(moved);
    println!("mixed_bytes={}|{}", csv(borrowed_bytes.as_ref().iter().copied()), csv(moved_bytes.as_ref().iter().copied()));
    for mode in 0..3 {
        let result = demo::maybe_options(&first, mode).map(|v| v.cloned());
        println!("maybe_clone={}", match result { Ok(Some(v)) => v.value().to_string(), Ok(None) => "none".to_owned(), Err(_) => "error".to_owned() });
    }
    let detached = repo.optional_reopen(true).unwrap();
    let from_item = Clone::clone(repo.find(1).unwrap().source_repo());
    for (key, requested) in [(1, 1), (2, 2), (1, 2), (0, 0)] {
        let child = repo.find(key).ok_or_else(|| std::io::Error::other("missing item"))
            .and_then(|item| item.maybe_source_repo(requested).map(|value| value.cloned()));
        println!("borrowed_handle={}", match child { Ok(Some(_)) => "some", Ok(None) => "none", Err(_) => "error" });
    }
    drop(repo);
    println!("detached_handle={}", from_item.differential_nonzero_count().get());
    println!("clones={}|{}", first.toggle(false).value(), second.value());
    println!("reopened={}", detached.differential_nonzero_count().get());
    println!("config_settings={}", from_config.active());
    let retained = std::sync::Arc::clone(&copy);
    drop(copy);
    println!("shared_detached={}", demo::shared_token_count(&retained));
    for empty in [true, false] {
        let snapshot = demo::reading_snapshot(empty);
        let kept = std::sync::Arc::clone(&snapshot);
        drop(snapshot);
        println!("shared_fields={}:{}:{}", kept.label, kept.left.value, csv(&kept.left.bytes));
    }
    let mark = demo::mark_snapshot();
    let copy = std::sync::Arc::clone(&mark);
    drop(mark);
    let bytes = copy.octets().to_vec();
    let level = copy.raw_level();
    drop(copy);
    println!("shared_readers={level}:{}", csv(&bytes));
    for (input, last, limit) in [(vec![], false, 3), (vec![255, 0], false, 0), (vec![255, 0], false, 9), (vec![7, 8], true, 1)] {
        use demo::gauges::{Sample, SampleEnd};
        let reader = demo::mark_snapshot();
        let value = reader.sample_at(&input, if last { SampleEnd::Last } else { SampleEnd::First }, limit);
        let next = reader.next_level(-3);
        drop(reader);
        let sample = match value {
            None => "-".into(), Some(Sample::Empty) => "empty".into(),
            Some(Sample::Bytes(v)) => csv(&v), Some(Sample::Cropped { length }) => format!("crop={length}"),
        };
        println!("sample={next}:{sample}");
    }
    for owned in [false, true] {
        for text in ["", "input", "receiver", "owned", "miss"] {
            let mut data = vec![255, 0, 128];
            let direct = demo::gauges::Mark::sample();
            let shared = demo::mark_snapshot();
            let source: &demo::gauges::Mark = if owned { &direct } else { &shared };
            let query = || demo::gauges::SampleQuery { text, data: &data };
            let echo = source.borrowed_sample(query());
            let echo = format!("{}:{}", echo.text, csv(echo.data));
            let view = source.sample_view(query()).map(|v| {
                format!("{}:{}:{}:{}", v.label.unwrap_or("-"), csv(v.bytes.as_ref()), csv(AsRef::<[u8]>::as_ref(v.key.as_ref())), v.level)
            });
            drop((direct, shared));
            data.fill(7);
            println!("view={echo}/{}", view.as_deref().unwrap_or("none"));
        }
    }
    for (text, mut data) in [("", vec![]), ("échelle", vec![0, 255, 128])] {
        let reader = demo::mark_snapshot();
        let query = || demo::gauges::SampleQuery { text, data: &data };
        let first = reader.read_sample(query());
        let second = reader.find_sample(query());
        let original = format!("{text}:{}", csv(&data));
        data.fill(7);
        drop(reader);
        let describe = |r: &demo::gauges::Reading| format!("{}:{}:{}", r.value, csv(&r.bytes), r.note.as_deref().unwrap());
        println!("record_query={original}|{}|{}", describe(&first), second.as_ref().map_or_else(|| "-".into(), describe));
        let copied = first.octets().to_vec();
        let caption = first.caption().map(str::to_owned);
        let extent = first.extent();
        let end = if text.is_empty() { demo::gauges::SampleEnd::First } else { demo::gauges::SampleEnd::Last };
        drop(first);
        println!("mirror_query={}:{}:{}..{}:{}", csv(&copied), caption.as_deref().unwrap_or("-"), extent.start, extent.end, end.code());
    }
    for (text, mut bytes) in [("", vec![255]), ("é", vec![255, 0, 128]), ("absent", vec![7])] {
        let reader = demo::mark_snapshot();
        let span = reader.label_span(text);
        let copied = reader.strip_marker(&bytes).map(<[u8]>::to_vec);
        bytes.fill(7);
        drop(reader);
        println!("query={}:{}", span.map_or("-".into(), |r| format!("{}..{}", r.start, r.end)), copied.map_or("-".into(), |v| csv(&v)));
    }
}
"#;

const CSHARP_RUNNER: &str = r#"
using System;
using System.Globalization;
using System.Text;
using Facade;

static class Program
{
    static string Csv<T>(T[] values) => string.Join(",", values);

    static void Main()
    {
        foreach (string inputText in new[] { "", "v", "value" }) {
            DemoObserveSamplesScope saved = default;
            using var observer = new DemoObserveSamplesScopeCallback((scope, label) => {
                using (label) {
                    saved = scope;
                    var has = Interop.demo_sample_event_has_flag(scope).AsOk();
                    var value = Interop.demo_flag_view_enabled(scope).AsOk();
                    string flag = value.IsNone ? "none" : value.AsSome() ? "true" : "false";
                    var index = Interop.demo_flag_view_index(scope).AsOk();
                    var optional = Interop.demo_flag_view_optional_index(scope).AsOk();
                    if (index.IsSome != optional.IsSome) throw new Exception("mismatched event variant");
                    string ids = index.IsNone ? "absent" : $"{index.AsSome()}/{(optional.AsSome().IsNone ? "none" : optional.AsSome().AsSome().ToString())}";
                    Console.WriteLine($"observed={label.String}/{(has ? "true" : "false")}/{flag}/{ids}");
                    var reading = Interop.demo_sample_event_as_reading(scope).AsOk();
                    Console.WriteLine("event-reading=" + (reading.IsNone ? "None" : $"Some({reading.AsSome().value_})"));
                    var count = Interop.demo_backup_item_count(scope).AsOk();
                    Console.WriteLine("event-count=" + (count.IsNone ? "None" : $"Some({count.AsSome()})"));
                    using var seenHook = "seen".Utf8();
                    using var repeatHook = "repeat".Utf8();
                    var seen = Interop.demo_inspect_backup(scope, seenHook).AsOk();
                    var repeat = Interop.demo_inspect_backup(scope, repeatHook).AsOk();
                    if (seen.IsSome != repeat.IsSome) throw new Exception("walk presence mismatch");
                    Console.WriteLine("event-walk=" + (seen.IsNone ? "None" : $"Some(({seen.AsSome()}, {repeat.AsSome()}))"));
                    using var fieldSeenHook = "seen".Utf8();
                    using var fieldRepeatHook = "repeat".Utf8();
                    var fieldSeen = Interop.demo_inspect_items(scope, fieldSeenHook).AsOk();
                    var fieldRepeat = Interop.demo_inspect_items(scope, fieldRepeatHook).AsOk();
                    if (fieldSeen.IsSome != fieldRepeat.IsSome) throw new Exception("field walk presence mismatch");
                    Console.WriteLine("field-walk=" + (fieldSeen.IsNone ? "None" : $"Some(({fieldSeen.AsSome()}, {fieldRepeat.AsSome()}))"));
                    using var bytesHook = "seen".Utf8();
                    var bytesWalk = Interop.demo_inspect_bytes(scope, bytesHook).AsOk();
                    Console.WriteLine("bytes-walk=" + (bytesWalk.IsNone ? "None" : $"Some({bytesWalk.AsSome()})"));
                    using var markerHook = "seen".Utf8();
                    var markers = Interop.demo_inspect_markers(scope, markerHook).AsOk();
                    Console.WriteLine("marker-walk=" + (markers.IsNone ? "None" : $"Some({markers.AsSome()})"));
                    foreach (nuint position in new nuint[] { 0, 1, 2, nuint.MaxValue }) {
                        using var hook = "seen".Utf8();
                        var element = Interop.demo_inspect_batch(scope, hook, position).AsOk();
                        Console.WriteLine("indexed-walk=" + (element.IsNone ? "None" : $"Some({element.AsSome()})"));
                    }
                    using var unknown = "unknown".Utf8();
                    if (!Interop.demo_inspect_backup(scope, unknown).IsErr) throw new Exception("unknown hook");
                }
            });
            using var inputString = inputText.Utf8();
            Interop.demo_observe_samples(inputString, inputText.Length != 0, observer).AsOk();
            if (!Interop.demo_sample_event_has_flag(saved).IsErr) throw new Exception("expired event scope");
            if (!Interop.demo_sample_event_as_reading(saved).IsErr) throw new Exception("expired reading");
            if (!Interop.demo_backup_item_count(saved).IsErr) throw new Exception("expired borrowed payload");
            using var expiredHook = "seen".Utf8();
            using var expiredFieldHook = "seen".Utf8();
            if (!Interop.demo_inspect_backup(saved, expiredHook).IsErr || !Interop.demo_inspect_items(saved, expiredFieldHook).IsErr) throw new Exception("expired walk");
        }
        foreach (uint value in new uint[] { 0, 0x41, 0xd7ff, 0xd800, 0xdfff, 0xe000, 0x1f980, 0x10ffff, 0x110000, uint.MaxValue }) {
            var result = Interop.demo_echo_scalar(value);
            Console.WriteLine("scalar=" + (result.IsErr ? "error" : result.AsOk().ToString(CultureInfo.InvariantCulture)));
        }
        foreach (var (values, fallback) in new (uint[], OptionUint)[] {
            ([], OptionUint.None), ([], OptionUint.Some(0x1f980)), ([0x41, 0x1f980], OptionUint.Some(0x5a))
        }) {
            using var slice = values.Slice();
            var result = Interop.demo_first_scalar(slice, fallback);
            var first = result.AsOk();
            Console.WriteLine("first-scalar=" + (first.IsSome ? first.AsSome().ToString(CultureInfo.InvariantCulture) : "none"));
        }
        using (var invalid = new uint[] { 0x41, 0xd800 }.Slice())
        using (var empty = Array.Empty<uint>().Slice()) {
            var invalidElement = Interop.demo_first_scalar(invalid, OptionUint.None);
            var invalidOption = Interop.demo_first_scalar(empty, OptionUint.Some(0x110000));
            if (!invalidElement.IsErr || !invalidOption.IsErr) throw new Exception("Expected invalid scalar input to return an error");
        }
        using var path = Encoding.UTF8.GetBytes(".").Slice();
        using var repo = Repo.Open(path);
        repo.MarkPairOwner();
        foreach (int seed in new[] { -2, -1, 0, 7 })
        for (int route = 0; route < 3; route++)
        {
            string result = "none";
            SampleCounterConfiguredScope saved = default;
            int visits = 0;
            using var cb = new SampleCounterConfiguredScopeCallback(scope => {
                visits++;
                saved = scope;
                int start = Interop.sample_counter_configured_scope_counter_read(scope).AsOk();
                int add = Interop.sample_counter_configured_scope_count_forward(scope, 3).AsOk();
                if (!Interop.sample_counter_configured_scope_count_forward(scope, -1).IsErr) throw new Exception("expected adjustment failure");
                int end = Interop.sample_counter_configured_scope_counter_read(scope).AsOk();
                result = $"{start}/{add}/{end}";
            });
            try
            {
                if (route == 0) Interop.repo_seeded_counter_doubled_scoped(seed, cb).AsOk();
                else
                {
                    var found = route == 1 ? Interop.repo_checked_counter_doubled_scoped(seed, cb) : Interop.repo_checked_counter_reversed_scoped(seed, cb);
                    if ((bool)found.AsOk() != (visits == 1)) throw new Exception("optional callback count");
                }
            }
            catch (EnumException<Error>) { if (visits != 0) throw; result = "error"; }
            if (visits > 1 || !Interop.sample_counter_configured_scope_counter_read(saved).IsErr) throw new Exception("scope escaped");
            Console.WriteLine("configured=" + result);
        }
        foreach (var mode in new[]{OptionModeMode.None, OptionModeMode.Some(ModeMode.Read), OptionModeMode.Some(ModeMode.Write)})
        foreach (uint offset in new uint[]{0, 1, 4})
        {
            var bytes = new byte[]{0, 255, 128};
            var labels = new List<OptionLabel>();
            bool failed = false;
            using (var data = bytes.Slice())
            using (var offsets = new[]{offset}.Slice())
                Interop.repo_seeded_counter_doubled_scoped(4, scope => {
                    var read = Interop.sample_counter_configured_scope_sample_label(scope, offsets, mode, data);
                    if (read.IsErr) failed = true;
                    else labels.Add(read.AsOk());
                }).AsOk();
            Array.Fill(bytes, (byte)42);
            if (failed) Console.WriteLine("configured-label=error");
            else {
                using var option = labels.Single();
                if (option.IsNone) Console.WriteLine("configured-label=none");
                else {
                    using var label = option.AsSome();
                    Console.WriteLine($"configured-label={label.text.String}/{Csv(label.data.ToArray())}");
                }
            }
        }
        using (var otherPath = Encoding.UTF8.GetBytes("second").Slice())
        using (var second = Repo.Open(otherPath))
        foreach (var (first, last) in new[] { (repo, second), (second, repo), (repo, repo) })
        {
            foreach (var (left, right) in new[] { (1u, 2u), (0u, 2u), (1u, 0u) })
            for (int tag = 0; tag < 4; tag++)
            {
                using var view = tag switch {
                    0 => PairView.Left(left, VecByte.From(new byte[] { 0, 255 }.AsSpan())),
                    1 => PairView.Both(left, right, "café".Utf8(), OptionUint.Some(3)),
                    2 => PairView.Twins(left, right),
                    _ => PairView.Empty,
                };
                try {
                    using var result = Interop.demo_pair_view_into_event(view, first, last, last).AsOk();
                    string resultText;
                    if (result.IsRenamed) {
                        var (before, after) = result.AsRenamed();
                        resultText = before.String + "/" + after.String;
                    } else {
                        resultText = result.IsClosed ? "closed" : result.AsOpened().ToString();
                    }
                    Console.WriteLine("pair-event=" + resultText);
                }
                catch (EnumException<Error>) { Console.WriteLine("pair-event=error"); }
                try { Console.WriteLine("pair-view=" + Interop.demo_pair_view_score(view, first, last, last).AsOk()); }
                catch (EnumException<Error>) { Console.WriteLine("pair-view=error"); }
            }
        }
        foreach (uint? key in new uint?[] { null, 0, 1, 2, 3, 4 })
        foreach (bool back in new[] { false, true })
        foreach (bool stop in new[] { false, true })
        {
            using var owner = Repo.Open(path);
            var owned = new List<IDisposable>();
            var labels = new List<Func<string>>();
            bool Forward(ResultGaugesSampleQueryUtf8String item) {
                owned.Add(item);
                labels.Add(() => item.IsErr ? "!" + item.AsErr().String : $"{item.AsOk().text.String}:{item.AsOk().data.ToArray()[0]}");
                return !stop;
            }
            bool Back(ResultGaugesReadingUtf8String item) {
                owned.Add(item);
                labels.Add(() => item.IsErr ? "!" + item.AsErr().String : $"{item.AsOk().value_}:{item.AsOk().bytes.ToArray()[0]}");
                return !stop;
            }
            try {
                string outcome;
                try {
                    var result = (key, back) switch {
                        (null, false) => owner.VisitTapeSamples(Forward), (null, true) => owner.VisitTapeLatest(Back),
                        (uint n, false) => owner.VisitItemTapeSamples(n, Forward), (uint n, true) => owner.VisitItemTapeLatest(n, Back)
                    };
                    outcome = result.IsNone ? "none" : result.AsSome() ? "done" : "stop";
                } catch (EnumException<Error>) { outcome = "error"; }
                owner.Dispose();
                Console.WriteLine($"tape={outcome}/{string.Join("|", labels.Select(read => read()))}");
            } finally { foreach (var item in owned) item.Dispose(); }
        }
        foreach (bool stop in new[] { false, true })
        {
            using var owner = Repo.Open(path);
            var items = new List<ResultListingUtf8String>();
            bool Add(ResultListingUtf8String item) { items.Add(item); return !stop; }
            bool done = stop ? owner.VisitShelfFragile(Add) : owner.VisitShelfRows(Add);
            owner.Dispose();
            var lines = new List<string>();
            foreach (var item in items)
                using (item) lines.Add(item.IsErr ? item.AsErr().String : item.AsOk().names[0].String);
            Console.WriteLine($"shelf={done.ToString().ToLowerInvariant()}/{string.Join("|", lines)}");
        }
        int pulls = 0;
        bool Count(ResultListingUtf8String item) { using (item) { pulls++; return false; } }
        try { repo.VisitShelfUnavailable(Count); throw new InvalidOperationException("missing listing error"); } catch (EnumException<Error>) { }
        try { repo.VisitShelfRows(Count); throw new InvalidOperationException("missing factory error"); } catch (EnumException<Error>) { }
        if (pulls != 0 || repo.VisitShelfFragile(Count) || pulls != 1) throw new InvalidOperationException("failed traversal pulled an item");
        foreach (bool stop in new[] { false, true })
        {
            var labels = new List<string>();
            bool done = repo.VisitShelfRowsTail(item => {
                using (item) labels.Add(item.IsErr ? item.AsErr().String : item.AsOk().names[0].String);
                return !stop;
            });
            Console.WriteLine($"tail={done.ToString().ToLowerInvariant()}/{string.Join("|", labels)}");
        }
        pulls = 0;
        foreach (var visit in new Action[] {
            () => repo.VisitShelfFragileTail(Count), () => repo.VisitShelfUnavailable(Count), () => repo.VisitShelfRowsTail(Count) })
        {
            try { visit(); throw new InvalidOperationException("missing pre-iteration failure"); } catch (EnumException<Error>) { }
        }
        if (pulls != 0) throw new InvalidOperationException("callback preceded iterator creation");
        if (repo.VisitShelfUnavailableTail() != 77) throw new InvalidOperationException("shadowed an existing method");
        foreach (var input in new byte[][] { [255, 0, 7], [], [33, 105, 110, 118, 97, 108, 105, 100], [221] })
        foreach (bool tail in new[] { false, true })
        foreach (bool stop in new[] { false, true })
        {
            var bytes = (byte[])input.Clone();
            using var query = bytes.Slice();
            using var owner = Repo.Open(path);
            var saved = new List<ResultListingUtf8String>();
            try
            {
                bool Add(ResultListingUtf8String item) {
                    saved.Add(item);
                    if (saved.Count == 1)
                    {
                        Array.Fill(bytes, (byte)42);
                        try { query.Dispose(); throw new Exception("disposed a borrowed query"); }
                        catch (InvalidOperationException) { }
                    }
                    return !stop;
                }
                bool done = tail ? owner.VisitShelfMatchingTail(query, Add) : owner.VisitShelfMatching(query, Add);
                query.Dispose();
                owner.Dispose();
                var labels = saved.Select(item => item.AsOk().names[0].String);
                Console.WriteLine($"matching={done.ToString().ToLowerInvariant()}/{string.Join("|", labels)}");
            }
            catch (EnumException<Error>) { Console.WriteLine("matching=error"); }
            finally { foreach (var item in saved) item.Dispose(); }
        }
        for (byte mode = 0; mode < 5; ++mode)
        using (var weight = Weight.RepoWeight(repo, 11))
        for (int variant = 0; variant < 3; ++variant)
        {
            var cache = variant == 2 ? weight : null;
            try {
                var score = variant == 0 ? repo.SampleEntryMagnitude(mode) : repo.WeightedEntryMagnitude(mode, cache);
                Console.WriteLine("entry-score=" + (score.IsNone ? "none" : score.AsSome().ToString()));
            } catch (EnumException<Error>) { Console.WriteLine("entry-score=error"); }
            foreach (string? text in new string?[] { null, "", "μ/é" })
            {
                using var suffix = text is null ? OptionUtf8String.None : OptionUtf8String.Some(text.Utf8());
                try {
                    using var owner = Repo.Open(path);
                    using var labels = variant == 0 ? owner.SampleEntryLabels(mode, suffix) : owner.WeightedEntryLabels(mode, cache, suffix);
                    owner.Dispose();
                    if (labels.IsNone) { Console.WriteLine("entry-labels=none"); continue; }
                    var entryNames = labels.AsSome().names;
                    using var entryName = entryNames[0];
                    using var entrySuffix = entryNames[1];
                    Console.WriteLine($"entry-labels={entryName.String}|{entrySuffix.String}");
                } catch (EnumException<Error>) { Console.WriteLine("entry-labels=error"); }
            }
        }
        foreach (uint id in new uint[] { 1, 2, 3, 5, 7 }) foreach (bool reverse in new[] { false, true }) {
            using var owner = Repo.Open(path);
            string observed;
            try {
                using var rows = reverse ? owner.ItemSurveyReverseWithJournal(id) : owner.ItemSurveyForwardWithJournal(id);
                owner.Dispose();
                var labels = new List<string>();
                for (int i = 0; i < rows.Count; i++) { using var label = rows[i]; labels.Add(label.String); }
                observed = string.Join("|", labels);
            } catch (EnumException<Error>) { observed = "error"; }
            Console.WriteLine($"survey={observed}/{repo.SurveyDropSize()}");
        }
        foreach (uint key in new uint[] { 0, 2, 5 }) foreach (uint value in new uint[] { 0, 3, 8 })
        foreach (bool slot in new[] { false, true }) foreach (bool scale in new[] { false, true }) {
            string observed, originalSample;
            try {
                var v = scale ? repo.ItemScaleSampleThenSample(key, value, slot) : repo.ItemWithSampleThenSample(key, value, slot);
                observed = v.IsNone ? "none" : v.AsSome().ToString();
            } catch (EnumException<Error>) { observed = "error"; }
            try { originalSample = repo.ItemSample(key, true).AsSome().ToString(); }
            catch (EnumException<Error>) { originalSample = "missing"; }
            Console.WriteLine($"built-sample={observed}/{originalSample}");
        }
        foreach (uint number in new uint[] { 0, 2, 7 }) {
            bool success;
            try { using var child = Repo.PrepareDraftIntoRepo(number); success = true; }
            catch (EnumException<Error>) { success = false; }
            using var trace = repo.DraftTrace();
            Console.WriteLine($"draft={success.ToString().ToLowerInvariant()}/{trace.String}");
            foreach (var (where, enabled) in new[] { ("", false), (".", false), ("étude", true) }) {
                using var location = Encoding.UTF8.GetBytes(where).Slice();
                using var options = BuilderOptions.New();
                options.Toggle(enabled);
                try {
                    using var child = Repo.TicketDraftBuildIntoRepo(number, location, options);
                    using var stamp = child.DraftTrace();
                    Console.WriteLine($"draft-build=true/{stamp.String}");
                } catch (EnumException<Error>) {
                    using var stamp = repo.DraftTrace();
                    Console.WriteLine($"draft-build=false/{stamp.String}");
                }
                try { options.Value(); throw new InvalidOperationException("factory input remained live"); }
                catch (ObjectDisposedException) { }
            }
        }
        if (repo.ReservedDraftIntoRepo() != 71) throw new InvalidOperationException("factory conversion name collision");
        foreach (var (catalogRoute, catalogSeeds) in new (int, uint[])[] {
            (0, []), (1, []), (2, []), (2, [3,13,8]), (2, [23]), (2, [8,99]) })
        foreach (var setting in Enumerable.Range(0, catalogRoute == 2 ? 9 : 1))
        foreach (int catalogLimit in new[] { 0, 1, 2 })
        {
            if (catalogSeeds.Contains(99u) && (catalogLimit != 1 || setting is not (0 or 3 or 5 or 8))) continue;
            using var catalogOwner = Repo.Open(path);
            var catalogInputs = (uint[])catalogSeeds.Clone();
            using var catalogSlice = catalogInputs.Slice();
            uint[] omitted = [13, 5];
            using var omittedSlice = omitted.Slice();
            var catalogRows = new List<ResultListingUtf8String>();
            string catalogState;
            bool CollectCatalog(ResultListingUtf8String row) {
                catalogRows.Add(row);
                Array.Fill(catalogInputs, 42u);
                Array.Fill(omitted, 42u);
                return catalogLimit == 0 || catalogRows.Count < catalogLimit;
            }
            try {
                bool completed = catalogRoute switch {
                    0 => catalogOwner.VisitCatalogReadAllIntoContents(CollectCatalog),
                    1 => catalogOwner.VisitItemCatalogReadAllIntoContents(2, CollectCatalog),
                    _ => setting switch {
                        0 => catalogOwner.VisitCatalogForReadAllIntoContents(catalogSlice, CollectCatalog),
                        1 => catalogOwner.VisitCatalogForBackwardsReadAllIntoContents(catalogSlice, CollectCatalog),
                        2 or 3 or 4 => catalogOwner.VisitCatalogForReverseIfReadAllIntoContents(catalogSlice,
                            setting == 2 ? OptionBool.None : OptionBool.Some(setting == 4), CollectCatalog),
                        5 or 6 or 7 => catalogOwner.VisitCatalogForSelectModeReadAllIntoContents(catalogSlice,
                            setting == 5 ? ModeMode.Read : setting == 6 ? ModeMode.Write : ModeMode.Admin, CollectCatalog),
                        _ => catalogOwner.VisitCatalogForOmitReadAllIntoContents(catalogSlice, omittedSlice, CollectCatalog)
                    }
                };
                catalogState = completed ? "done" : "stop";
            } catch (EnumException<Error>) { catalogState = "open-error"; }
            catalogOwner.Dispose();
            catalogSlice.Dispose();
            omittedSlice.Dispose();
            var catalogText = new List<string>();
            foreach (var row in catalogRows) using (row) {
                if (row.IsErr) { catalogText.Add("!" + row.AsErr().String); continue; }
                using var catalogLabel = row.AsOk().names[0];
                catalogText.Add(catalogLabel.String);
            }
            Console.WriteLine($"catalog={catalogState}/{string.Join("|", catalogText)}");
        }
        foreach (uint[] seedsForKeys in new uint[][] { [], [3,13,5,8], [23], [7,99] })
        foreach (bool reverseKeys in new[]{false,true}) foreach (var getter in new[]{0,1,2}) foreach (var stopAt in new[]{0,1,3}) {
            if (seedsForKeys.Contains(99u) && (reverseKeys || stopAt != 1)) continue;
            using var owner = Repo.Open(path);
            using var tipSlice = seedsForKeys.ToArray().Slice();
            var keyRows = new List<ResultUintUtf8String>();
            var keyLists = new List<ResultVecUintUtf8String>();
            bool SaveKey(ResultUintUtf8String row) { keyRows.Add(row); return stopAt==0 || keyRows.Count<stopAt; }
            bool SaveKeys(ResultVecUintUtf8String row) { keyLists.Add(row); return stopAt==0 || keyLists.Count<stopAt; }
            string keyState;
            try {
                bool completed = (getter, reverseKeys) switch {
                    (0,false) => owner.VisitCatalogForReadAllPiece(tipSlice, SaveKey),
                    (0,true) => owner.VisitCatalogForBackwardsReadAllPiece(tipSlice, SaveKey),
                    (1,false) => owner.VisitCatalogForReadAllCheckedPiece(tipSlice, SaveKey),
                    (1,true) => owner.VisitCatalogForBackwardsReadAllCheckedPiece(tipSlice, SaveKey),
                    (2,false) => owner.VisitCatalogForReadAllCollectPieces(tipSlice, SaveKeys),
                    _ => owner.VisitCatalogForBackwardsReadAllCollectPieces(tipSlice, SaveKeys)
                };
                keyState=completed ? "done" : "stop";
            } catch (EnumException<Error>) { keyState="error"; }
            owner.Dispose();
            tipSlice.Dispose();
            var keyText = new List<string>();
            foreach (var row in keyRows) using(row) { keyText.Add(row.IsErr ? "!"+row.AsErr().String : row.AsOk().ToString()); }
            foreach (var row in keyLists) using(row) {
                keyText.Add(row.IsErr ? "!"+row.AsErr().String : "["+string.Join(",",row.AsOk().ToArray())+"]");
            }
            Console.WriteLine($"walk-keys={keyState}/{string.Join("|",keyText)}");
        }
        foreach (var (seeds, limit) in new (uint[], int)[] { ([],0), ([0,13,3,5],0), ([7,99],1), ([23],0) })
        foreach (bool check in new[] {false, true}) {
            using var tips = seeds.Slice();
            var rows = new List<string>();
            string state;
            try {
                bool done = check ? repo.VisitCatalogForReadAllCheckedNumber(tips, row => {
                    using (row) { rows.Add(row.IsErr ? "!" + row.AsErr().String : row.AsOk().IsSome ? row.AsOk().AsSome().ToString() : "-"); }
                    return limit == 0 || rows.Count < limit;
                }) : repo.VisitCatalogForReadAllNumber(tips, row => {
                    using (row) { rows.Add(row.IsErr ? "!" + row.AsErr().String : row.AsOk().ToString()); }
                    return limit == 0 || rows.Count < limit;
                });
                state = done ? "done" : "stop";
            } catch (EnumException<Error>) { state = "error"; }
            Console.WriteLine($"scalar={state}/{string.Join("|", rows)}");
        }
        foreach (var (seeds, limit) in new (uint[], int)[] { ([],0), ([0,13,3,5],0), ([7,99],1), ([23],0) })
        foreach (uint? skip in new uint?[] {null,13,5,0}) {
            using var tips = seeds.Slice();
            var seen = new List<uint>();
            var rows = new List<string>();
            string state;
            try {
                bool done = repo.VisitCatalogForRetainingCheckedNumber(tips, n => {
                    seen.Add(n);
                    return n != skip;
                }, row => {
                    using (row) { rows.Add(row.IsErr ? "!" + row.AsErr().String : row.AsOk().IsSome ? row.AsOk().AsSome().ToString() : "-"); }
                    return limit == 0 || rows.Count < limit;
                });
                state = done ? "done" : "stop";
            } catch (EnumException<Error>) { state = "error"; }
            Console.WriteLine($"predicate={state}/{string.Join(",", seen)}/{string.Join("|", rows)}");
        }
        using (var tips = new uint[]{7,9}.Slice()) {
            byte[] first = [];
            var kept = new List<uint>();
            repo.VisitCatalogForRetainFirstIfNumber(tips,
                bytes => { using (bytes) first = bytes.ToArray(); return false; },
                row => { using (row) kept.Add(row.AsOk()); return true; });
            Console.WriteLine($"first-predicate=[{string.Join(", ", first)}]/[{string.Join(", ", kept)}]");
        }
        foreach (var (seed, select, offset) in new (uint,uint,byte)[] {(2,4,0),(3,2,1),(2,7,0),(99,2,0),(1,2,8),(3,2,9)}) {
            string shown;
            try { using var data = repo.WorksheetChooseThenPreview(seed,select,offset); shown=data.IsSome ? Convert.ToHexString(data.AsSome().ToArray()) : "-"; }
            catch (EnumException<Error>) { shown = "error"; }
            Console.WriteLine($"preview={shown}/{repo.WorksheetTrace()}");
        }
        foreach (var (seed, from, advance, at) in new (uint,byte,byte,byte)[] {(3,0,1,0),(2,1,0,1),(3,1,3,0),(3,7,0,0)}) {
            string shown;
            try { var data=repo.WorksheetMarksFromAdvanceThenPeek(seed,from,advance,at); shown=data.IsSome ? data.AsSome().ToString() : "-"; }
            catch (EnumException<Error>) { shown="error"; }
            Console.WriteLine($"peek={shown}/{repo.WorksheetTrace()}");
        }
        if (repo.VisitCatalogReadAllPiece() != 89) throw new InvalidOperationException("key visitor collision");
        foreach (bool keyedSheet in new[]{false,true}) foreach (uint initial in new uint[]{0,3,99})
        foreach (uint nextValue in new uint[]{0,5,7}) foreach (int edit in new[]{0,1,2}) {
            string sheetResult;
            try {
                uint key = (keyedSheet,edit) switch {
                    (false,0) => repo.WorksheetSeal(initial), (true,0) => repo.ItemWorksheetSeal(initial),
                    (false,1) => repo.WorksheetChooseThenSeal(initial,nextValue), (true,1) => repo.ItemWorksheetChooseThenSeal(initial,nextValue),
                    (false,2) => repo.WorksheetAdoptThenSeal(initial,nextValue), _ => repo.ItemWorksheetAdoptThenSeal(initial,nextValue)
                };
                sheetResult=key.ToString();
            } catch (EnumException<Error>) { sheetResult="error"; }
            Console.WriteLine($"worksheet={sheetResult}/{repo.WorksheetTrace()}");
        }
        foreach (bool keyed in new[]{false, true}) foreach (uint seed in new uint[]{0, 3, 99})
        foreach (byte offset in new byte[]{0, 1, 4}) foreach (byte? start in new byte?[]{null, 0, 1, 4})
        foreach (bool advance in new[]{false, true}) {
            if (!keyed && start.HasValue && !advance) continue;
            string mark;
            try {
                uint id = (keyed, start.HasValue, advance) switch {
                    (false, false, false) => repo.WorksheetMarksReadMark(seed),
                    (false, false, true) => repo.WorksheetMarksAdvanceThenReadMark(seed, offset),
                    (false, true, true) => repo.WorksheetMarksFromAdvanceThenReadMark(seed, start!.Value, offset),
                    (true, false, false) => repo.ItemWorksheetMarksReadMark(seed),
                    (true, false, true) => repo.ItemWorksheetMarksAdvanceThenReadMark(seed, offset),
                    (true, true, false) => repo.ItemWorksheetMarksFromReadMark(seed, start!.Value),
                    (true, true, true) => repo.ItemWorksheetMarksFromAdvanceThenReadMark(seed, start!.Value, offset),
                    _ => throw new InvalidOperationException(),
                };
                mark = id.ToString();
            } catch (EnumException<Error>) { mark = "error"; }
            Console.WriteLine($"marks={mark}/{repo.WorksheetTrace()}");
        }
        if (repo.WorksheetMarksFromReadMark() != 93) throw new InvalidOperationException("nested view name collision");
        foreach (bool keyed in new[]{false, true}) foreach (uint seed in new uint[]{0, 3, 4, 99})
        foreach (uint peer in new uint[]{0, 2, 7}) foreach (int mode in new[]{0, 1, 2, 3, 4}) {
            if (!keyed && mode >= 3) continue;
            string answer;
            try {
                var record = (keyed, mode) switch {
                    (false,0) => repo.WorksheetReadPeer(seed, peer),
                    (true,0) => repo.ItemWorksheetReadPeer(seed, peer),
                    (false,1 or 2) => repo.WorksheetAdjustSelectThenReadPeer(seed, mode == 2, peer),
                    (true,1 or 2) => repo.ItemWorksheetAdjustSelectThenReadPeer(seed, mode == 2, peer),
                    _ => repo.ItemWorksheetAdjustTallyThenReadPeer(seed, mode == 4 ? OptionBool.Some(true) : OptionBool.None, peer),
                };
                answer = record.number.ToString();
            } catch (EnumException<Error>) { answer = "error"; }
            Console.WriteLine($"peer-record={answer}/{repo.WorksheetTrace()}");
        }
        foreach (bool keyed in new[]{false, true}) foreach (uint seed in new uint[]{0, 2, 5, 99}) foreach (int mode in new[]{0,1,2,3,4,5}) {
            string result;
            try {
                if (mode < 3) {
                    using var data = new byte[]{1, 3, 255}.Slice();
                    var enabled = mode == 0 ? OptionBool.None : OptionBool.Some(mode == 2);
                    bool matches = keyed ? repo.ItemWorksheetContainsMark(seed, data, enabled) : repo.WorksheetContainsMark(seed, data, enabled);
                    result = matches ? "yes" : "no";
                } else {
                    uint arg = mode == 3 ? 0u : mode == 4 ? 4u : 7u;
                    var count = keyed ? repo.ItemWorksheetRemaining(seed, arg) : repo.WorksheetRemaining(seed, arg);
                    result = count.IsNone ? "none" : count.AsSome().ToString();
                }
            } catch (EnumException<Error>) { result = "error"; }
            Console.WriteLine($"scalar-query={result}/{repo.WorksheetTrace()}");
        }
        if (repo.ItemWorksheetTrace(2) != 2 || repo.WorksheetTrace() != 1) throw new InvalidOperationException("alternate scalar reader");
        foreach (uint key in new uint[]{0, 2, 9}) foreach (byte rounds in new byte[]{0, 1, 2, 3, 4}) foreach (int setting in new[]{0,1,2,3}) {
            string result;
            try {
                using var branch = setting switch {
                    0 => Branch.ItemReviewBranch(repo, key, rounds),
                    1 => Branch.ItemReviewBranchWithMark(repo, key, rounds, 7),
                    2 => Branch.ItemReviewBranchWithWeigh(repo, key, rounds, OptionPlainInspection.None),
                    _ => Branch.ItemReviewBranchWithWeigh(repo, key, rounds, OptionPlainInspection.Some(new PlainInspection { number = 5 })),
                };
                result = branch.Value().ToString();
            } catch (EnumException<Error>) { result = "error"; }
            Console.WriteLine($"branch-adjust={result}/{repo.WorksheetTrace()}");
        }
        using (var reserved = Branch.ItemReviewBranchWithReserved(repo, 2)) {
            if (reserved.Value() != 95) throw new InvalidOperationException("callback setter name collision");
        }
        if (repo.WorksheetAdjustTallyThenReadPeer() != 94) throw new InvalidOperationException("configured peer read collision");
        if (repo.WorksheetReservedThenSeal() != 91) throw new InvalidOperationException("worksheet name collision");
        if (repo.VisitReservedCatalogReadAllIntoContents() != 41) throw new InvalidOperationException("catalog name collision");
        if (repo.VisitCatalogBackwardsReadAllIntoContents() != 37) throw new InvalidOperationException("configured catalog name collision");
        ConfigScope oldConfig = default;
        using (var other = Repo.Open(path))
        {
            repo.WithConfig(outer => {
                oldConfig = outer;
                uint original = repo.ConfigScopeSerial(outer);
                try { other.ConfigScopeSerial(outer); throw new Exception("scope accepted on another repository"); } catch (EnumException<Error>) { }
                bool distinct = false;
                repo.WithConfig(inner => { distinct = repo.ConfigScopeSerial(inner) != original; });
                bool stable = repo.ConfigScopeSerial(outer) == original;
                Console.WriteLine($"view={stable.ToString().ToLowerInvariant()}/{distinct.ToString().ToLowerInvariant()}/{repo.ConfigScopeDepth(outer)}");
            });
        }
        try { repo.ConfigScopeSerial(oldConfig); throw new Exception("expired config scope accepted"); } catch (EnumException<Error>) { }
        for (int attempt = 0; attempt < 3; ++attempt)
        {
            int calls = 0;
            string value = "none";
            try {
                bool entered = repo.WithCheckedConfig(scope => { calls++; value = repo.CheckedConfigScopeDepth(scope).ToString(); });
                if (calls != (entered ? 1 : 0)) throw new Exception("optional callback count");
            }
            catch (EnumException<Error>) { if (calls != 0) throw; value = "error"; }
            Console.WriteLine("checked-view=" + value);
        }
        using (var seed = Level.Default())
        {
            ReadingLogScope expired = default;
            foreach (bool useSeed in new[] { false, true })
            {
                repo.WithReadingLog(useSeed ? seed : null, scope =>
                {
                    expired = scope;
                    if (useSeed)
                    {
                        try { seed.Increment(1); throw new Exception("cache accepted a mutable call while borrowed"); }
                        catch (InvalidOperationException) { }
                    }
                    var first = repo.RecordReading(scope, 11);
                    try { repo.RecordReading(scope, -4); throw new InvalidOperationException("missing native error"); }
                    catch (EnumException<Error>) { }
                    var second = repo.RecordReading(scope, 8);
                    var inner = 0;
                    repo.WithReadingLog(null, nested => { inner = repo.RecordReading(nested, 2); });
                    var offThread = System.Threading.Tasks.Task.Run(() =>
                    {
                        try { repo.ReadingsTotal(scope); return false; } catch (EnumException<Error>) { return true; }
                    }).GetAwaiter().GetResult();
                    if (!offThread) throw new InvalidOperationException("scope escaped its thread");
                    Console.WriteLine($"ledger={first}/{second}/{inner}/{repo.ReadingsTotal(scope)}");
                });
                try { repo.ReadingsTotal(expired); throw new InvalidOperationException("expired scope"); } catch (EnumException<Error>) { }
            }
            try { repo.WithReadingLog(null, scope => { expired = scope; throw new FormatException("ledger callback"); }); throw new InvalidOperationException("lost callback exception"); }
            catch (FormatException e) when (e.Message == "ledger callback") { }
            try { repo.ReadingsTotal(expired); throw new InvalidOperationException("unwound scope"); } catch (EnumException<Error>) { }
        }
        using (var settings = ProducedSettings.RepoSettings(repo))
        {
            Console.WriteLine("settings=" + (settings.Active() ? "true" : "false"));
            settings.Enable(true);
            Console.WriteLine("settings_enabled=" + (settings.Active() ? "true" : "false"));
        }
        using (var level = Level.Default())
        {
            Console.WriteLine($"level={level.Current()}");
            level.Increment(4);
            Console.WriteLine($"raised={level.Current()}");
        }
        foreach (bool newest in new[] { false, true })
        {
            using var packet = Packet.RepoPacket(repo, newest);
            Console.WriteLine($"deref={repo.PageValue(packet)}");
            using var counts = repo.CountMap(newest);
            using var totals = repo.Totals(newest);
            var direct = new List<string>();
            for (int i = 0; i < counts.Count; i++) {
                using var entry = counts[i];
                direct.Add($"{entry.item0.String}={entry.item1}");
            }
            var nested = new List<string>();
            for (int i = 0; i < totals.counts.Count; i++) {
                using var entry = totals.counts[i];
                nested.Add($"{entry.item0.String}={entry.item1}");
            }
            foreach (var entries in new[] { direct, nested }) {
                entries.Sort(StringComparer.Ordinal);
                Console.WriteLine("hash=" + string.Join("|", entries));
            }
        }
        for (byte mode = 0; mode < 4; mode++)
        {
            try
            {
                using var selected = SelectedLevel.RepoSelectLevel(repo, mode);
                if (selected is null) Console.WriteLine("selection=none");
                else
                {
                    using var level = Level.SelectedLevelFinish(selected);
                    Console.WriteLine($"selection={level.Current()}");
                    try { using var again = Level.SelectedLevelFinish(selected); throw new InvalidOperationException("second transfer succeeded"); }
                    catch (ObjectDisposedException) { }
                }
            }
            catch (EnumException<Error>) { Console.WriteLine("selection=error"); }
            using var inspection = RepoInspect.FromRepoInspect(repo, mode);
            var result = inspection.Answer();
            Console.WriteLine("inspection=" + (result.IsNone ? "None" : result.AsSome() ? "Some(true)" : "Some(false)"));
        }
        Console.WriteLine($"plain={repo.PlainInspection().number}");
        foreach (int n in new[] { -17, 0, int.MaxValue })
        {
            using var scale = GaugesScale.RepoScale(repo, n);
            Console.WriteLine($"scale={scale.RawLevel()},{scale.NextLevel()}");
        }
        for (byte mode = 0; mode < 3; mode++)
        {
            try
            {
                using var mark = GaugesMark.RepoTakeMark(repo, mode);
                using var bytes = mark?.Octets();
                if (mark is null) Console.WriteLine("mark=none");
                else
                {
                    using var label = mark.Label();
                    Console.WriteLine("mark=" + Csv(bytes!.ToArray()) + "|" + (label.IsNone ? "-" : label.AsSome().String) + "|" + mark.RawLevel());
                }
            }
            catch (EnumException<Error>) { Console.WriteLine("mark=error"); }
        }
        foreach (var text in new[] { "", "échelle", "invalid" })
        {
            using var input = text.Utf8();
            using var secondInput = text.Utf8();
            using var optionalMark = GaugesMark.RepoOptionalMark(repo, secondInput);
            string suffix = optionalMark is null ? "/false" : "/true";
            try
            {
                using var mark = GaugesMark.RepoMarkForText(repo, input);
                using var bytes = mark?.Octets();
                Console.WriteLine("text_mark=" + (bytes is null ? "none" : Csv(bytes.ToArray())) + suffix);
            }
            catch (EnumException<Error>) { Console.WriteLine("text_mark=error" + suffix); }
        }
        for (byte mode = 0; mode < 4; mode++)
        {
            try
            {
                using var data = GaugesCalibration.RepoCalibration(repo, mode);
                if (data is null) { Console.WriteLine("calibration=none"); continue; }
                using var bytes = data.Bytes();
                using var caption = data.Caption();
                using var readings = data.Readings();
                using var selected = data.Selected();
                using var pairs = data.Pairs();
                using var independent = data.Pairs();
                uint number = data.Number(), guard = repo.VerifyCalibration(data);
                data.Dispose();
                independent.Dispose();
                static string Reading(GaugesReading r) => $"{r.value_}:{Csv(r.bytes.ToArray())}:{(r.note.IsNone ? "-" : r.note.AsSome().String)}";
                var values = new List<string>();
                for (int i = 0; i < readings.Count; ++i) { using var r = readings[i]; values.Add(Reading(r)); }
                var entries = new List<string>();
                for (int i = 0; i < pairs.Count; ++i) { using var pair = pairs[i]; entries.Add($"{pair.item0.String}={Csv(pair.item1.ToArray())}"); }
                Console.WriteLine($"calibration={number}|{(caption.IsNone ? "-" : caption.AsSome().String)}|{Csv(bytes.ToArray())}|{guard}|{string.Join("/", values)}|{(selected.IsNone ? "-" : Reading(selected.AsSome()))}|{string.Join("/", entries)}");
            }
            catch (EnumException<Error>) { Console.WriteLine("calibration=error"); }
        }
        using (var calibrated = GaugesCalibration.RepoCalibration(repo, 2)!)
        {
            calibrated.Rewind();
            foreach (uint step in new uint[] { 5, uint.MaxValue, 11 })
            {
                calibrated.Advance(step);
                using var bytes = calibrated.Bytes();
                Console.WriteLine($"advanced={calibrated.Number()}:{repo.VerifyCalibration(calibrated)}:{Csv(bytes.ToArray())}");
            }
        }
        using (var counter = GaugesCounter.RepoCounter(repo, 19))
        {
            Console.WriteLine($"step={counter.Step()},{counter.Step()}");
            counter.Reset();
            Console.WriteLine($"reset={counter.Step()}");
        }
        foreach (bool empty in new[] { true, false })
        {
            using var readings = GaugesReadings.RepoReadings(repo, empty);
            using var rows = readings.Rows();
            using var optionalRows = readings.MaybeRows();
            using var first = readings.FirstOwned();
            bool valid;
            try { readings.RequireRows(); valid = true; }
            catch (EnumException<Error>) { valid = false; }
            readings.Dispose();
            var copied = new List<string>();
            for (int i = 0; i < rows.Count; ++i)
            {
                using var row = rows[i];
                copied.Add($"{row.value_}:{Csv(row.bytes.ToArray())}:{(row.note.IsNone ? "-" : row.note.AsSome().String)}");
            }
            Console.WriteLine("rows=" + string.Join("|", copied));
            Console.WriteLine("optional_rows=" + (optionalRows.IsNone ? "None" : $"Some({optionalRows.AsSome().Count})"));
            Console.WriteLine("require_rows=" + (valid ? "true" : "false"));
            using var item = first.IsNone ? null : first.AsSome();
            Console.WriteLine("first_owned=" + (item is null ? "-" : $"{item.value_}:{Csv(item.bytes.ToArray())}"));
        }
        using (var batch = Interop.demo_reading_batch().AsOk())
        using (var row = batch.item0[0])
            Console.WriteLine($"batch={row.value_},{(batch.item1 ? "true" : "false")}");
        foreach (string? overlay in new string?[] { null, "", "süd/leaf" })
        {
            using var beta = VecByte.From("beta"u8);
            using var a = VecByte.From("a"u8);
            using var locator = new Locator { anchor = VecByte.From("café"u8),
                overlay = overlay is null ? OptionVecByte.None : OptionVecByte.Some(VecByte.From(Encoding.UTF8.GetBytes(overlay).AsSpan())),
                roots = VecVecByte.From(new[] { beta, a }.AsSpan()), flag = overlay is not null };
            using var answer = Interop.demo_read_locator(locator).AsOk();
            Console.WriteLine($"locator={answer.String}");
        }
        foreach (bool reject in new[] { false, true })
        {
            using var left = Level.Default();
            using var right = Level.Default();
            left.Increment(2); right.Increment(7);
            try { Interop.demo_read_slots(left, left, 3, false); throw new InvalidOperationException("overlapping ownership"); }
            catch (InvalidOperationException e) when (e.Message.Contains("borrow", StringComparison.OrdinalIgnoreCase)) { }
            using var retired = Level.Default(); retired.Dispose();
            try { Interop.demo_read_slots(left, retired, 3, false); throw new InvalidOperationException("disposed input accepted"); }
            catch (ObjectDisposedException) { }
            if (left.Current() != 39) throw new InvalidOperationException("first input lost before invocation");
            var answer = Interop.demo_read_slots(left, right, 3, reject);
            Console.WriteLine("slots=" + (answer.IsOk ? answer.AsOk().ToString() : "error"));
            foreach (var old in new[] { left, right })
            {
                try { old.Current(); throw new InvalidOperationException("input survived its transfer"); }
                catch (ObjectDisposedException) { }
            }
        }
        foreach (uint number in new uint[] { 0, 15, uint.MaxValue })
        {
            using var reader = Repo.Open(path);
            try
            {
                using var entry = reader.DemoEntryMeasured(number);
                reader.Dispose();
                Console.WriteLine($"entry={entry.name.String}/{entry.bits}");
            }
            catch (EnumException<Error>) { Console.WriteLine("entry=error"); }
        }
        foreach (byte extra in new byte[] { 0, 1 })
        {
            using var level = Level.Default();
            level.Increment(extra);
            Console.WriteLine("finished=" + (Interop.demo_level_finish(level).IsOk ? "true" : "false"));
            try { level.Current(); throw new InvalidOperationException("terminal move left an alias usable"); }
            catch (ObjectDisposedException) { }
            level.Dispose();
        }
        using (var level = Level.Default())
        {
            Interop.demo_level_discard(level).AsOk();
            try { Interop.demo_level_discard(level); throw new InvalidOperationException("second terminal move succeeded"); }
            catch (ObjectDisposedException) { }
        }
        foreach (var (id, limit) in new (uint, int)[] { (1,0), (2,0), (7,0), (7,2), (99,1) })
        {
            using var reader = Repo.Open(path);
            var samples = new List<ResultMeasurementUtf8String>();
            var outcome = reader.VisitItemMaybeMeasurements(id, item => { samples.Add(item); return limit == 0 || samples.Count != limit; });
            reader.Dispose();
            var rows = new List<string>();
            foreach (var result in samples)
            {
                using (result)
                {
                    if (result.IsErr) { rows.Add(result.AsErr().String); continue; }
                    var sample = result.AsOk();
                    if (sample.IsReading) { var r = sample.AsReading(); rows.Add($"{r.id}/{r.text.String}"); }
                    else { var bytes = sample.AsBytes(); rows.Add($"[{string.Join(", ", bytes.item0.ToArray())}]/[{string.Join(", ", bytes.item1.ToArray())}]"); }
                }
            }
            var complete = outcome.IsNone ? "None" : (outcome.AsSome() ? "Some(true)" : "Some(false)");
            Console.WriteLine($"measurements={complete}/{string.Join(";", rows)}");
        }
        bool callbackThrew = false;
        try
        {
            repo.VisitItemMeasurements(99, item => { item.Dispose(); throw new FormatException("visitor exception"); });
        }
        catch (FormatException e) when (e.Message == "visitor exception") { callbackThrew = true; }
        if (!callbackThrew) throw new InvalidOperationException("callback exception lost");
        static string PacketRows(List<VecByte> values)
        {
            try { return "[" + string.Join(", ", values.Select(v => "[" + string.Join(", ", v.ToArray()) + "]")) + "]"; }
            finally { foreach (var value in values) value.Dispose(); }
        }
        foreach (var (guard, limit) in new[] { (false, 0), (false, 2), (true, 1) })
        {
            var packets = new List<VecByte>();
            bool done = Interop.visit_demo_packet_labels(guard, v => { packets.Add(v); return limit == 0 || packets.Count != limit; }).AsOk();
            Console.WriteLine($"packets={done.ToString().ToLowerInvariant()}/{PacketRows(packets)}");
        }
        foreach (var (empty, limit) in new[] { (false, 0), (false, 1), (true, 0) })
        {
            var packets = new List<VecByte>();
            using var readings = GaugesReadings.RepoReadings(repo, empty);
            var limited = new List<VecByte>();
            if (!readings.VisitPacketsUpTo(1, v => { limited.Add(v); return true; })) throw new InvalidOperationException("reader stopped");
            bool done = readings.VisitPackets(v => { packets.Add(v); return limit == 0 || packets.Count != limit; });
            readings.Dispose();
            Console.WriteLine($"slices={done.ToString().ToLowerInvariant()}/{PacketRows(packets)}/{PacketRows(limited)}");
        }
        try {
            Interop.visit_demo_packet_labels(true, v => { v.Dispose(); throw new FormatException("packet callback"); });
            throw new InvalidOperationException("byte visitor swallowed exception");
        } catch (FormatException e) when (e.Message == "packet callback") { }
        using (var first = Weight.RepoWeight(repo, 9))
        using (var second = Weight.RepoMaybeWeight(repo, 2))
        using (var absent = Weight.RepoMaybeWeight(repo, 0))
        {
            foreach (var (left, right, reject) in new (Weight?, Weight?, bool)[] {
                (absent, null, false), (first, null, false), (null, second, false), (first, second, false),
                (first, first, false), (first, second, true) })
            {
                try { Console.WriteLine($"weighted={repo.Weighted(left, right, reject)}"); }
                catch (EnumException<Error>) { Console.WriteLine("weighted=error"); }
            }
            second!.Dispose();
            try { repo.Weighted(first, second, false); throw new InvalidOperationException("disposed borrow succeeded"); }
            catch (ObjectDisposedException) { }
            Console.WriteLine($"weight={repo.RequiredWeight(first)}");
            var nullability = new System.Reflection.NullabilityInfoContext();
            var parameters = typeof(Repo).GetMethod(nameof(Repo.Weighted))!.GetParameters();
            if (parameters.Take(2).Any(p => nullability.Create(p).ReadState != System.Reflection.NullabilityState.Nullable))
                throw new InvalidOperationException("optional service argument lost its nullable annotation");
        }
        using (var ledger = Ledger.RepoLedger(repo))
        {
            for (int i = 0; i < 3; i++)
            {
                string outcome = "ok";
                try { repo.UpdateLedger(ledger); }
                catch (EnumException<Error>) { outcome = "error"; }
                Console.WriteLine($"ledger={outcome}|{ledger.Total()}");
            }
        }
        using (var branch = Branch.New())
        using (var firstSelection = Branch.Select(branch, false))
        using (var child = Branch.Select(branch, true))
        {
            Console.WriteLine($"selected={branch.Value()}|{firstSelection.Value()}|{child.Value()}");
            branch.Dispose();
            child.WithValue(92);
            Console.WriteLine($"detached_selection={child.Value()}");
        }
        foreach (byte[] bytes in new byte[][] { [], [0, 255], [128, 0], [1] })
        {
            using var slice = bytes.Slice();
            var result = Interop.demo_parsed_total(slice);
            Console.WriteLine("parsed=" + (result.IsErr ? "error" : result.AsOk().ToString(CultureInfo.InvariantCulture)));
        }
        Console.WriteLine("keyed_sum=" + repo.DemoSumItems(7, 13));
        try
        {
            _ = repo.DemoSumItems(7, 0);
            Console.WriteLine("keyed_missing=false");
        }
        catch (EnumException<Error>)
        {
            Console.WriteLine("keyed_missing=true");
        }
        using (var keyedOptions = repo.DemoPathOptionsFromItem(7))
            Console.WriteLine("keyed_path=" + Encoding.UTF8.GetString(keyedOptions.base_path.ToArray()));
        using (var numbers = repo.DifferentialSmallNumbers())
            Console.WriteLine("smallvec=" + Csv(numbers.ToArray()));
        using (var numbers = repo.DifferentialSortedNumbers())
            Console.WriteLine("btree=" + Csv(numbers.ToArray()));
        using (var pairs = repo.DifferentialMapPaths())
        {
            var entries = new string[pairs.Count];
            for (int i = 0; i < pairs.Count; i++)
            {
                using var pair = pairs[i];
                var paths = new string[pair.item1.Count];
                for (int j = 0; j < paths.Length; j++)
                {
                    using var pathBytes = pair.item1[j];
                    paths[j] = Encoding.UTF8.GetString(pathBytes.ToArray());
                }
                entries[i] = pair.item0.String + ":" + string.Join(",", paths);
            }
            Console.WriteLine("map=" + string.Join(";", entries));
        }

        foreach (var input in new[] { OptionNuint.None, OptionNuint.Some(0), OptionNuint.Some(4096), OptionNuint.Some(nuint.MaxValue) })
        {
            var size = repo.DifferentialOptionalSize(input);
            Console.WriteLine("optional_size=" + (size.IsNone ? "None" : $"Some({size.AsSome()})"));
        }

        foreach (var input in new string?[] { null, "", "café/leaf" })
        {
            using var options = new PathOptions {
                base_path = VecByte.From("base"u8),
                index_output = input is null ? OptionVecByte.None : OptionVecByte.Some(VecByte.From(Encoding.UTF8.GetBytes(input).AsSpan())),
            };
            using var paths = repo.DifferentialPaths(options);
            var output = paths.index_output.IsNone ? "none" : $"some({Encoding.UTF8.GetString(paths.index_output.AsSome().ToArray())})";
            Console.WriteLine($"path_fields={Encoding.UTF8.GetString(paths.base_path.ToArray())}|{output}");
            using var bytes = Encoding.UTF8.GetBytes(input ?? "").Slice();
            using var optionalPath = repo.DifferentialOptionalPath(input is null ? OptionSliceByte.None : OptionSliceByte.Some(bytes));
            Console.WriteLine("optional_path=" + (optionalPath.IsNone ? "none" : $"some({Encoding.UTF8.GetString(optionalPath.AsSome().ToArray())})"));
        }

        using (var directory = Encoding.UTF8.GetBytes("café").Slice())
        using (var temporary = Interop.demo_path_options_temporary().AsOk())
        using (var indexed = Interop.demo_path_options_indexed(directory).AsOk())
        {
            foreach (var preset in new[] { temporary, indexed })
            {
                foreach (bool preferIndex in new[] { false, true })
                {
                    using var chosen = Interop.demo_path_options_index_or_base(in preset, preferIndex, in preset).AsOk();
                    Console.WriteLine("chosen_path=" + Encoding.UTF8.GetString(chosen.ToArray()));
                }
                using var options = repo.DifferentialPaths(preset);
                var index = options.index_output.IsNone ? "none" : Encoding.UTF8.GetString(options.index_output.AsSome().ToArray());
                Console.WriteLine($"factory={Encoding.UTF8.GetString(options.base_path.ToArray())}|{index}");
            }
        }

        foreach (var mode in new[] { ModeMode.Read, ModeMode.Write, ModeMode.Admin })
        {
            var value = mode;
            using var label = Interop.demo_mode_mode_label(ref value).AsOk();
            Console.WriteLine("mode_label=" + label.String);
            foreach (var option in new[] { OptionBool.None, OptionBool.Some(false), OptionBool.Some(true) })
            {
                bool enabled = Interop.demo_mode_mode_enabled(mode, option).AsOk();
                Console.WriteLine("mode_enabled=" + (enabled ? "true" : "false"));
            }
        }

        foreach (var (text, data) in new[] { ("", Array.Empty<byte>()), ("café", new byte[] { 0, 0xff, 0x80 }) })
        {
            using var label = new Label { text = text.Utf8(), data = VecByte.From(data.AsSpan()) };
            using var direct = Interop.demo_echo_label(label).AsOk();
            Console.WriteLine($"label={direct.text.String}|{Csv(direct.data.ToArray())}");
            using var optionalLabel = Interop.demo_optional_label(OptionLabel.Some(direct)).AsOk();
            var returnedLabel = optionalLabel.AsSome();
            Console.WriteLine($"some_label={returnedLabel.text.String}|{Csv(returnedLabel.data.ToArray())}");
        }
        using (var absent = Interop.demo_optional_label(OptionLabel.None).AsOk())
            Console.WriteLine("absent_label=" + (absent.IsNone ? "true" : "false"));
        using (var firstLabel = new Label { text = "naïve".Utf8(), data = VecByte.From(new byte[] { 0, 255 }.AsSpan()) })
        using (var otherLabel = new Label { text = "".Utf8(), data = VecByte.From(new byte[] { 128, 0 }.AsSpan()) })
        using (var namedLabel = Interop.demo_named_into_label(otherLabel).AsOk())
        {
            Console.WriteLine($"named_label={namedLabel.text.String}|{Csv(namedLabel.data.ToArray())}");
            using var combined = Interop.demo_combine_into_labels(firstLabel, namedLabel, "prefix".Utf8()).AsOk();
            Console.WriteLine("into_labels=" + Csv(combined.ToArray()));
        }
        foreach (long nanos in new long[] { -1_000_000_000, -250_000_000, -100, 0, 100, 2_123_456_700 })
        {
            var time = Interop.demo_time_from_nanos(nanos).AsOk();
            using var record = new FileTimes { modified = OptionRustSystemTime.Some(time), samples = VecRustSystemTime.From(new[] { time }.AsSpan()) };
            using var returned = Interop.demo_file_times(record).AsOk();
            long modified = Interop.demo_nanos_from_time(returned.modified).AsOk().AsSome();
            long sample = Interop.demo_nanos_from_time(OptionRustSystemTime.Some(returned.samples[0])).AsOk().AsSome();
            Console.WriteLine($"time={time.seconds},{time.nanoseconds}|{modified}|{sample}");
        }
        using (var record = new FileTimes { modified = OptionRustSystemTime.None, samples = VecRustSystemTime.From(Array.Empty<RustSystemTime>().AsSpan()) })
        using (var empty = Interop.demo_file_times(record).AsOk())
            Console.WriteLine("time_none=" + (empty.modified.IsNone && Interop.demo_nanos_from_time(OptionRustSystemTime.None).AsOk().IsNone ? "true" : "false"));
        var invalidTime = new RustSystemTime { seconds = -1, nanoseconds = 1_000_000_000 };
        if (!Interop.demo_nanos_from_time(OptionRustSystemTime.Some(invalidTime)).IsErr)
            throw new InvalidOperationException("Invalid timestamp fraction was accepted");

        var halfOpen = repo.DifferentialRange(new RustRangeU32 { start = 12, end = 3 });
        Console.WriteLine($"range={halfOpen.start}..{halfOpen.end}");
        using (var envelope = repo.DifferentialRangeEnvelopeDefault())
        {
            var optionalRange = envelope.optional.AsSome();
            Console.WriteLine($"range_record={envelope.current.start}..{envelope.current.end}|{optionalRange.start}..{optionalRange.end}");
        }
        foreach (uint mask in new uint[] { 0, 1, 0x101, 0x8000_0000 })
            Console.WriteLine("flags=" + repo.DifferentialFlags(mask).ToString(CultureInfo.InvariantCulture));
        var flags = repo.DifferentialFlagRecord();
        Console.WriteLine($"flag_record={flags.signature}|{flags.signed_mask.AsSome()}|{repo.DifferentialBorrowedFlags()}");
        Console.WriteLine("nonzero=" + repo.DifferentialNonzeroCount().ToString(CultureInfo.InvariantCulture));
        var optional = repo.DifferentialMaybeNonzero();
        Console.WriteLine("optional=" + optional.AsSome().ToString(CultureInfo.InvariantCulture));

        using (var record = repo.DifferentialSmallRecord())
        {
            string[] words = new string[record.words.Count];
            for (int i = 0; i < words.Length; i++)
            {
                using var word = record.words[i];
                words[i] = word.String;
            }
            Console.WriteLine("record=" + record.count.ToString(CultureInfo.InvariantCulture)
                + "|" + Csv(record.ranks.ToArray()) + "|" + Csv(words));
        }
        using (var name = repo.DifferentialNativeName())
            Console.WriteLine("osbytes=" + Convert.ToHexString(name.ToArray()));

        byte[][] names = OperatingSystem.IsWindows()
            ? new byte[][] { [], [0, 0, 65, 0, 255, 254], [61, 216, 128, 222], [0, 216, 97, 0, 0, 220] }
            : new byte[][] { [], [0, 65, 255], [240, 159, 154, 128], [237, 160, 128] };
        foreach (var data in names)
        {
            try
            {
                using var encoded = repo.NativeUnits(data.AsSpan());
                Array.Fill(data, (byte)42);
                Console.WriteLine("native_units=" + Convert.ToHexString(encoded.ToArray()));
            }
            catch (EnumException<Error>) { Console.WriteLine("native_units=error"); }
        }
        if (OperatingSystem.IsWindows())
        {
            try { using var invalid = repo.NativeUnits(new byte[] { 65 }.AsSpan()); throw new Exception("accepted half a code unit"); }
            catch (EnumException<Error>) {}
        }
        foreach (var data in new byte[][] { [], [255], [0, 1], [0, 1, 255, 128, 0] })
        {
            using var tailResult = Interop.demo_after_prefix(data.AsSpan());
            try
            {
                using var tail = tailResult.AsOk();
                Console.WriteLine("reader_tail=" + Csv(tail.ToArray()));
            }
            catch (EnumException<Error>) { Console.WriteLine("reader_tail=error"); }
            using var joined = repo.ReadPair(new byte[] { 255, 0 }.AsSpan(), data.AsSpan());
            Array.Fill(data, (byte)42);
            Console.WriteLine("reader_pair=" + Csv(joined.ToArray()));
        }
        try
        {
            _ = repo.DifferentialFailure();
            Console.WriteLine("error=missing");
        }
        catch (EnumException<Error>)
        {
            Console.WriteLine("error=expected");
        }

        var original = SharingToken.RepoSharedToken(repo);
        var copy = SharingToken.CloneShared(original);
        Console.WriteLine("shared_before=" + repo.DifferentialTokenCount(copy).ToString(CultureInfo.InvariantCulture));
        original.Dispose();
        Console.WriteLine("shared_after=" + repo.DifferentialTokenCount(copy).ToString(CultureInfo.InvariantCulture));
        for (byte mode = 0; mode < 3; mode++)
        {
            try
            {
                using var token = SharingToken.RepoOptionalToken(repo, mode);
                Console.WriteLine("optional_service=" + (token is null ? "none" : repo.DifferentialTokenCount(token).ToString(CultureInfo.InvariantCulture)));
            }
            catch (EnumException<Error>)
            {
                Console.WriteLine("optional_service=error");
            }
        }
        using var fromConfig = ProducedSettings.ConfigSettings(repo, true);
        foreach (var (key, arg) in new (uint, uint)[] { (0, 0), (1, 1), (2, 2), (1, 9) })
        {
            try
            {
                using var token = SharingToken.ItemOptionalToken(repo, key, arg, 2, 3, 4);
                Console.WriteLine("item_token=" + (token is null ? "none" : repo.DifferentialTokenCount(token).ToString(CultureInfo.InvariantCulture)));
            }
            catch (EnumException<Error>) { Console.WriteLine("item_token=error"); }
        }
        foreach (var (key, arg) in new (uint, uint)[] { (0, 0), (1, 1), (2, 2), (1, 9) })
        {
            try
            {
                using var child = Repo.ItemOpenRepo(repo, key, arg, 4);
                Console.WriteLine("item_repo=" + (child is null ? "none" : "some"));
            }
            catch (EnumException<Error>) { Console.WriteLine("item_repo=error"); }
        }
        for (int mode=0; mode<6; mode++) {
            using var left=BuilderOptions.New();
            using var other=BuilderOptions.New();
            using var go=Encoding.UTF8.GetBytes("go").Slice();
            left.Toggle(mode!=3);
            other.ChangeRuleWithKeepsOdd();
            switch(mode) {
                case 0: left.ChooseRule(false,go); break;
                case 1: left.ChooseRuleWithKeepsEven(go); break;
                case 2: left.ChangeRule(true); break;
                case 3: case 4: left.ReviseWithChooseRule(false,go); break;
                default: left.TransformWithChooseRuleWithKeepsEven(go); break;
            }
            using var badPath=new byte[]{255}.Slice();
            try { left.ChooseRule(false,badPath); throw new InvalidOperationException("invalid path accepted"); }
            catch (EnumException<Error>) { }
            var saved=string.Join(", ",new uint[]{0,3,4}.Select(n=>$"({(left.Accepts(n) ? 1 : 0)}, {(other.Accepts(n) ? 1 : 0)})"));
            left.DecideEmptyWithZeroRule(); bool zero=left.Value(); left.DecidePairWithPairRule(); bool pair=left.Value();
            other.DecideEmpty(false); bool no=other.Value(); other.DecidePair(false);
            if(left.ChooseRuleWithKeepsOdd()!=83) throw new InvalidOperationException("native member collision");
            Console.WriteLine($"stored=[{saved}]/{zero.ToString().ToLowerInvariant()}/{pair.ToString().ToLowerInvariant()}/{no.ToString().ToLowerInvariant()}/{((bool)other.Value()).ToString().ToLowerInvariant()}");
        }
        using (var editable = BuilderOptions.New())
        {
            editable.ReviseWithToggle(true);
            Console.WriteLine($"revise-skipped={((bool)editable.Value()).ToString().ToLowerInvariant()}");
            using var go = Encoding.UTF8.GetBytes("go").Slice();
            editable.TransformWithFromPath(go, true);
            Console.WriteLine($"transform-pair={((bool)editable.Value()).ToString().ToLowerInvariant()}");
            using var invalid = new byte[] { 255 }.Slice();
            try { editable.ReviseWithFromPath(invalid, false); throw new InvalidOperationException("invalid path accepted"); }
            catch (EnumException<Error>) { }
            if (!editable.Value()) throw new InvalidOperationException("failed conversion changed the receiver");
            editable.ReviseWithToggle(false);
            editable.TransformWithFlipped();
            Console.WriteLine($"revise-after={((bool)editable.Value()).ToString().ToLowerInvariant()}/{editable.ReviseWithFlipped()}");
        }
        foreach (var (present, fail) in new[] { (false, false), (true, false), (true, true) })
        {
            using var options = BuilderOptions.New();
            options.Toggle(present);
            try
            {
                using var child = Repo.BuilderOptionsIntoOptionalRepo(options, fail);
                Console.WriteLine("moved_repo=" + (child is null ? "none" : "some"));
            }
            catch (EnumException<Error>) { Console.WriteLine("moved_repo=error"); }
            try { options.Value(); throw new InvalidOperationException("consumed service remained live"); }
            catch (ObjectDisposedException) { }
            using var made = Repo.FromRepo(present);
            Console.WriteLine("free_repo=" + (made is null ? "false" : "true"));
        }
        foreach (var sample in new[] { Array.Empty<byte>(), new byte[] { 0, 255, 128, 1 }, Encoding.UTF8.GetBytes("café") })
        {
            var input = (byte[])sample.Clone();
            using var slice = input.Slice();
            using var copied = Interop.demo_view_octets(slice).AsOk();
            slice.Dispose();
            Array.Fill(input, (byte)42);
            Console.WriteLine("octets=" + Convert.ToHexString(copied.ToArray()));
            using var first = new byte[] { 9 }.Slice();
            using var last = sample.Slice();
            try
            {
                using var joined = repo.JoinOctets(first, last);
                Console.WriteLine("join_octets=" + Convert.ToHexString(joined.ToArray()));
            }
            catch (EnumException<Error>) { Console.WriteLine("join_octets=error"); }
        }
        using var detached = Repo.OptionalReopen(repo, true) ?? throw new InvalidOperationException("missing handle");
        using var firstClone = BuilderOptions.RepoBorrowedOptions(repo);
        foreach (byte mode in new byte[] { 0, 1, 2 })
        {
            try
            {
                using var output = repo.WindowPair(new byte[] { 0, 255, 128 }, mode);
                Console.WriteLine("window=" + (output.IsNone ? "none" : Csv(output.AsSome().item0.ToArray()) + "|" + Csv(output.AsSome().item1.ToArray())));
            }
            catch (EnumException<Error>) { Console.WriteLine("window=error"); }
        }
        foreach (var input in new byte[][] { [], [7, 0], [255] })
        {
            using var bytes = input.Slice();
            var result = Interop.demo_window_locate_via_from_workspace_with_defaults_flag(bytes);
            bool flag = result.AsOk();
            bool nested = Interop.demo_window_locate_via_from_workspace_with_defaults_view_has_marker(bytes).AsOk();
            var length = Interop.demo_window_locate_via_from_workspace_with_defaults_data_len(bytes).AsOk();
            var entryCount = Interop.demo_window_locate_via_from_workspace_with_defaults_listing_contents_len(bytes).AsOk();
            Console.WriteLine($"local_field={flag.ToString().ToLowerInvariant()}/{nested.ToString().ToLowerInvariant()}/{length}/{entryCount}");
        }
        using var secondClone = BuilderOptions.RepoBorrowedOptions(repo);
        foreach (byte mode in new byte[] { 0, 1, 2 })
        {
            try
            {
                using var value = repo.SmallValue(mode);
                Console.WriteLine("borrowed_bytes=" + (value.IsNone ? "none" : Csv(value.AsSome().ToArray())));
            }
            catch (EnumException<Error>) { Console.WriteLine("borrowed_bytes=error"); }
        }
        using (var pair = repo.SmallPair())
            Console.WriteLine("mixed_bytes=" + Csv(pair.item0.AsSome().ToArray()) + "|" + Csv(pair.item1.ToArray()));
        foreach (byte mode in new byte[] { 0, 1, 2 })
        {
            try
            {
                using var maybeCopy = BuilderOptions.DemoMaybeOptions(firstClone, mode);
                Console.WriteLine("maybe_clone=" + (maybeCopy is null ? "none" : maybeCopy.Value() ? "true" : "false"));
            }
            catch (EnumException<Error>) { Console.WriteLine("maybe_clone=error"); }
        }
        using var fromItem = Repo.ItemSourceRepo(repo, 1);
        foreach (var (key, requested) in new (uint, uint)[] { (1, 1), (2, 2), (1, 2), (0, 0) })
        {
            try
            {
                using var child = Repo.ItemMaybeSourceRepo(repo, key, requested);
                Console.WriteLine("borrowed_handle=" + (child is null ? "none" : "some"));
            }
            catch (EnumException<Error>) { Console.WriteLine("borrowed_handle=error"); }
        }
        repo.Dispose();
        Console.WriteLine("detached_handle=" + fromItem.DifferentialNonzeroCount().ToString(CultureInfo.InvariantCulture));
        firstClone.Toggle(false);
        Console.WriteLine("clones=" + (firstClone.Value() ? "true" : "false") + "|" + (secondClone.Value() ? "true" : "false"));
        Console.WriteLine("reopened=" + detached.DifferentialNonzeroCount().ToString(CultureInfo.InvariantCulture));
        Console.WriteLine("config_settings=" + (fromConfig.Active() ? "true" : "false"));
        using var retained = SharingToken.CloneShared(copy);
        copy.Dispose();
        Console.WriteLine("shared_detached=" + Interop.demo_shared_token_count(retained).AsOk().ToString(CultureInfo.InvariantCulture));
        foreach (bool empty in new[] { true, false })
        {
            using var snapshot = ReadingSnapshot.DemoReadingSnapshot(empty);
            using var kept = ReadingSnapshot.CloneShared(snapshot);
            snapshot.Dispose();
            using var reading = kept.Left();
            var label = kept.Label();
            kept.Dispose();
            Console.WriteLine($"shared_fields={label}:{reading.value_}:{Csv(reading.bytes.ToArray())}");
        }
        using var markSnapshot = MarkSnapshot.DemoMarkSnapshot();
        using var markCopy = MarkSnapshot.CloneShared(markSnapshot);
        markSnapshot.Dispose();
        using var markBytes = markCopy.Octets();
        var markLevel = markCopy.RawLevel();
        markCopy.Dispose();
        Console.WriteLine($"shared_readers={markLevel}:{Csv(markBytes.ToArray())}");
        foreach (var (input, last, limit) in new[] { (Array.Empty<byte>(), false, 3), (new byte[] {255, 0}, false, 0),
            (new byte[] {255, 0}, false, 9), (new byte[] {7, 8}, true, 1) })
        {
            using var reader = MarkSnapshot.DemoMarkSnapshot();
            using var arg = input.Slice();
            using var result = reader.SampleAt(arg, last ? GaugesSampleEnd.Last : GaugesSampleEnd.First, (nuint)limit);
            var next = reader.NextLevel(-3);
            reader.Dispose();
            arg.Dispose();
            Array.Fill(input, (byte)42);
            var sample = "-";
            if (result.IsSome)
            {
                var value = result.AsSome();
                sample = value.IsEmpty ? "empty" : value.IsBytes ? Csv(value.AsBytes().ToArray()) : $"crop={value.AsCropped()}";
            }
            Console.WriteLine($"sample={next}:{sample}");
        }
        foreach (bool owned in new[] { false, true })
        foreach (var text in new[] { "", "input", "receiver", "owned", "miss" })
        {
            var bytes = new byte[] { 255, 0, 128 };
            using var input = new GaugesSampleQuery { text = text.Utf8(), data = VecByte.From(bytes.AsSpan()) };
            using var owner = Repo.Open(path);
            using var direct = GaugesMark.RepoTakeMark(owner, 1)!;
            owner.Dispose();
            using var shared = MarkSnapshot.DemoMarkSnapshot();
            using var echo = owned ? direct.BorrowedSample(in input) : shared.BorrowedSample(in input);
            using var view = owned ? direct.SampleView(in input) : shared.SampleView(in input);
            input.Dispose();
            direct.Dispose();
            shared.Dispose();
            Array.Fill(bytes, (byte)7);
            var result = "none";
            if (view.IsSome)
            {
                var v = view.AsSome();
                result = $"{(v.label.IsSome ? v.label.AsSome().String : "-")}:{Csv(v.bytes.ToArray())}:{Csv(v.key.ToArray())}:{v.level}";
            }
            Console.WriteLine($"view={echo.text.String}:{Csv(echo.data.ToArray())}/{result}");
        }
        foreach (var (text, data) in new[] { ("", Array.Empty<byte>()), ("échelle", new byte[] { 0, 255, 128 }) })
        {
            using var reader = MarkSnapshot.DemoMarkSnapshot();
            using var query = new GaugesSampleQuery { text = text.Utf8(), data = VecByte.From(data.AsSpan()) };
            using var first = reader.ReadSample(in query);
            using var second = reader.FindSample(in query);
            var inputAfterCalls = $"{query.text.String}:{Csv(query.data.ToArray())}";
            query.Dispose();
            reader.Dispose();
            Array.Fill(data, (byte)7);
            static string Describe(GaugesReading r) => $"{r.value_}:{Csv(r.bytes.ToArray())}:{r.note.AsSome().String}";
            Console.WriteLine($"record_query={inputAfterCalls}|{Describe(first)}|{(second.IsSome ? Describe(second.AsSome()) : "-")}");
            using var copied = Interop.demo_gauges_reading_octets(in first).AsOk();
            using var caption = Interop.demo_gauges_reading_caption(in first).AsOk();
            var extent = Interop.demo_gauges_reading_extent(in first).AsOk();
            var end = text.Length == 0 ? GaugesSampleEnd.First : GaugesSampleEnd.Last;
            var code = Interop.demo_gauges_sample_end_code(end).AsOk();
            first.Dispose();
            Console.WriteLine($"mirror_query={Csv(copied.ToArray())}:{(caption.IsSome ? caption.AsSome().String : "-")}:{extent.start}..{extent.end}:{code}");
        }
        foreach (var (text, input) in new[] { ("", new byte[] {255}), ("é", new byte[] {255,0,128}), ("absent", new byte[] {7}) })
        {
            using var reader = MarkSnapshot.DemoMarkSnapshot();
            using var needle = text.Utf8();
            using var bytesArg = input.Slice();
            var span = reader.LabelSpan(needle);
            using var found = reader.StripMarker(bytesArg);
            bytesArg.Dispose();
            Array.Fill(input, (byte)7);
            reader.Dispose();
            var bounds = span.IsSome ? $"{span.AsSome().start}..{span.AsSome().end}" : "-";
            Console.WriteLine($"query={bounds}:{(found.IsSome ? Csv(found.AsSome().ToArray()) : "-")}");
        }
    }
}
"#;

const PROJECT: &str = r#"
<Project Sdk="Microsoft.NET.Sdk">
  <PropertyGroup>
    <OutputType>Exe</OutputType>
    <TargetFramework>net11.0</TargetFramework>
    <LangVersion>preview</LangVersion>
    <ImplicitUsings>enable</ImplicitUsings>
    <Nullable>enable</Nullable>
    <EnablePreviewFeatures>true</EnablePreviewFeatures>
    <AllowUnsafeBlocks>true</AllowUnsafeBlocks>
  </PropertyGroup>
</Project>
"#;

fn run(mut command: Command, label: &str) -> String {
    let output: Output = command.output().unwrap_or_else(|error| panic!("{label}: could not start: {error}"));
    assert!(
        output.status.success(),
        "{label} failed ({}):\nstdout:\n{}\nstderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("differential transcript must be UTF-8")
}

fn normalized(text: &str) -> Vec<&str> {
    text.lines().map(|line| line.trim_end_matches('\r')).filter(|line| !line.is_empty()).collect()
}

fn compare(original: &str, managed: &str) -> Result<(), String> {
    let expected = normalized(original);
    let actual = normalized(managed);
    if expected == actual {
        return Ok(());
    }
    let differences = (0..expected.len().max(actual.len()))
        .filter_map(|index| {
            let rust = expected.get(index).copied().unwrap_or("<missing>");
            let csharp = actual.get(index).copied().unwrap_or("<missing>");
            (rust != csharp).then(|| format!("line {}: original Rust {rust:?} versus generated C# {csharp:?}", index + 1))
        })
        .collect::<Vec<_>>()
        .join("\n");
    Err(format!("Differential validation failed:\n{differences}"))
}

/// Runs when dotnet is installed, in the same disposable fixture workspace as
/// the pinned nightly Rust end-to-end test. Native compilation is always tested.
pub(super) fn verify(workspace: &Path) {
    if !Command::new("dotnet").arg("--version").output().is_ok_and(|output| output.status.success()) {
        eprintln!("Skipping C# differential comparison: dotnet SDK unavailable");
        return;
    }
    let reference = workspace.join("demo/src/bin/differential_reference.rs");
    fs::create_dir_all(reference.parent().expect("binary parent")).expect("create native reference source directory");
    fs::write(&reference, RUST_ORACLE).expect("write native baseline");
    let mut native = Command::new("cargo");
    native.args(["+nightly-2026-07-18", "run", "--offline", "-q", "-p", "demo", "--bin", "differential_reference"]);
    native.arg("--manifest-path").arg(workspace.join("Cargo.toml"));
    let expected = run(native, "original Rust");

    let mut build_native = Command::new("cargo");
    build_native.args(["+nightly-2026-07-18", "build", "--offline", "-q", "-p", "facade"]);
    build_native.arg("--manifest-path").arg(workspace.join("Cargo.toml"));
    run(build_native, "native generated facade");

    let project = workspace.join("differential");
    assert!(project.is_dir(), "generated C# bindings were not staged");
    assert!(
        fs::read_dir(&project).expect("generated C# sources").flatten().any(|entry| entry.path().extension().is_some_and(|ext| ext == "cs")),
        "generated C# binding source is absent"
    );
    fs::write(project.join("Differential.csproj"), PROJECT).expect("write C# project");
    fs::write(project.join("Program.cs"), CSHARP_RUNNER).expect("write C# comparison program");

    let mut build_csharp = Command::new("dotnet");
    build_csharp.args(["build", "--nologo", "--verbosity", "quiet"]).arg(project.join("Differential.csproj"));
    run(build_csharp, "generated C# build");
    let native_library = format!("{}facade.{}", std::env::consts::DLL_PREFIX, std::env::consts::DLL_EXTENSION);
    fs::copy(workspace.join("target/debug").join(&native_library), project.join("bin/Debug/net11.0").join(&native_library))
        .unwrap_or_else(|error| panic!("could not stage compiled native library {native_library}: {error}"));
    let mut managed = Command::new("dotnet");
    managed.args(["run", "--no-build", "--project"]).arg(project.join("Differential.csproj"));
    let actual = run(managed, "generated C#");
    compare(&expected, &actual).unwrap_or_else(|error| panic!("{error}\nOriginal Rust:\n{expected}\nGenerated C#:\n{actual}"));
}

#[cfg(test)]
mod tests {
    use super::compare;

    #[test]
    fn comparator_pinpoints_the_mismatched_conversion() {
        let difference = compare("smallvec=2,3,5\nnonzero=42\n", "smallvec=2,5\nnonzero=42\n").unwrap_err();
        assert!(difference.contains("line 1: original Rust \"smallvec=2,3,5\" versus generated C# \"smallvec=2,5\""), "{difference}");
        assert!(compare("a=1\r\nb=2\n", "a=1\nb=2\r\n").is_ok());
        assert!(compare("label=space \n", "label=space\n").is_err(), "trailing spaces must be observable");
    }
}
