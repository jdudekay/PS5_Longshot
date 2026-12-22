//! The whole lift on a small synthetic image (instructions assembled here, none from the game): its files, each C
//! file and unit compiled by clang where there is one, and the cache's hits and misses.

use super::*;
use build_core::report::Format;
use std::process::Command;

const BASE: u64 = 0x8000_0000;
const F0: u64 = BASE + 0x10;
const F1: u64 = BASE + 0x20;
const HOOK: u64 = BASE + 0x30;
/// The made-up image's build id.
const BUILD: &str = "00ff00ff00ff00ff00ff00ff00ff00ff00ff00ff";

/// A scratch folder of its own for a test.
fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("longshot-builder-whole-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn put(mem: &mut [u8], at: u64, bytes: &[u8]) {
    let at = (at - BASE) as usize;
    mem[at..at + bytes.len()].copy_from_slice(bytes);
}

/// An image folder: one module, `main`, its MOD0 at 0x200 with an empty dynamic section; code from 0x10: f0 calls
/// f1, f1 calls the hooked address; three hooks (a host function, an NVN function, an import to stub).
fn image_dir(dir: &Path) -> PathBuf {
    let mut mem = vec![0u8; 0x1000];
    put(&mut mem, BASE + 4, &0x200u32.to_le_bytes());
    let code: [(u64, u32); 8] = [
        (F0, 0x9400_0004),       // bl f1
        (F0 + 4, 0x9100_0400),   // add x0, x0, #1
        (F0 + 8, 0xd65f_03c0),   // ret
        (F1, 0x9100_0400),       // add x0, x0, #1
        (F1 + 4, 0x9400_0003),   // bl HOOK
        (F1 + 8, 0xd65f_03c0),   // ret
        (HOOK, 0xd65f_03c0),     // (the hooked address: not lifted)
        (HOOK + 4, 0xd65f_03c0), // (another)
    ];
    for (pc, w) in code {
        put(&mut mem, pc, &w.to_le_bytes());
    }
    put(&mut mem, BASE + 0x200, b"MOD0");
    put(&mut mem, BASE + 0x204, &0x20i32.to_le_bytes()); // (the dynamic section at 0x220: a DT_NULL)
    let image = dir.join("image");
    std::fs::create_dir_all(&image).unwrap();
    std::fs::write(image.join("image.bin"), &mem).unwrap();
    let json = format!(
        r#"{{"base": {BASE}, "end": {}, "modules": [{{"name": "main", "base": {BASE}, "size": 4096,
            "build_id": "{BUILD}", "init": {}, "segments": [{{"name": ".text", "addr": {}, "size": 256}},
            {{"name": ".rodata", "addr": {}, "size": 256}}]}}],
            "hooks": [{{"addr": {HOOK}, "c": "imp_hosted", "sym": "hosted"}},
                      {{"addr": {}, "c": "imp_nvnFoo", "sym": "nvnFoo"}},
                      {{"addr": {}, "c": "imp__ZN2nn3svc3BarEv", "sym": "_ZN2nn3svc3BarEv"}}],
            "exports": {{"nnMain": {F0}}}}}"#,
        BASE + 0x1000,
        F0,
        BASE + 0x10,
        BASE + 0x200,
        HOOK + 4,
        HOOK + 8,
    );
    std::fs::write(image.join("image.json"), json).unwrap();
    let host = dir.join("host");
    std::fs::create_dir_all(&host).unwrap();
    std::fs::write(host.join("a.c"), "void imp_hosted(Ctx *c) { }\n").unwrap();
    let mut npdm = vec![0u8; 0x80];
    npdm[..4].copy_from_slice(b"META");
    npdm[0xE] = 44;
    npdm[0x1C..0x20].copy_from_slice(&0x10_0000u32.to_le_bytes());
    std::fs::write(dir.join("main.npdm"), npdm).unwrap();
    image
}

fn options(dir: &Path) -> LiftOptions {
    let mut o = LiftOptions::new(image_dir(dir), dir.join("gen"));
    o.host = Some(dir.join("host"));
    o.npdm = Some(dir.join("main.npdm"));
    o.sizing = Sizing { budget: 1, hot_budget: 1, cold_budget: 1 }; // (a unit per function)
    o.jobs = 2;
    o
}

fn quiet() -> Reporter {
    Reporter::to(Format::Text, Box::new(std::io::sink()))
}

/// clang (or `CC`); a test fails without one, unless `LONGSHOT_NO_CLANG=1` says to pass over what needs it.
fn clang() -> Option<String> {
    let cc = std::env::var("CC").unwrap_or_else(|_| "clang".into());
    let found = Command::new(&cc).arg("--version").output().ok().filter(|o| o.status.success()).map(|_| cc);
    if found.is_none() && std::env::var("LONGSHOT_NO_CLANG").as_deref() != Ok("1") {
        panic!("no clang to compile the lift's files with (LONGSHOT_NO_CLANG=1 passes over these checks)");
    }
    found
}

fn compiles(cc: &str, file: &Path, include: &Path) {
    let out = file.with_extension("o");
    let r = Command::new(cc)
        .args(["-c", "-O1", "-Wall", "-Werror", "-Wno-unused-command-line-argument", "-Wno-override-module", "-mcx16"])
        .arg("-I")
        .arg(include)
        .arg(file)
        .arg("-o")
        .arg(&out)
        .output()
        .unwrap();
    assert!(r.status.success(), "{}: {}", file.display(), String::from_utf8_lossy(&r.stderr));
}

/// The site tables of one site, `t.one`, of form `at` in f1 (found by its add and its bl), in `dir/tables-<at>`.
fn site_tables(dir: &Path, at: &str) -> PathBuf {
    let t = dir.join(format!("tables-{at}"));
    let locs = t.join("sites").join(BUILD);
    std::fs::create_dir_all(&locs).unwrap();
    let def = "format = 2\n\n[[site]]\nname = \"t.one\"\ndoc = \"f1 is called\"\nat = \"AT\"\nshape = \"event\"\n\
               thread = \"serial\"\n";
    std::fs::write(t.join("sites").join("sites.toml"), def.replace("AT", at)).unwrap();
    let loc = format!(
        "format = 2\nbuild = \"{BUILD}\"\n\n[[site]]\nname = \"t.one\"\nfunction = \"f_{F1:08x}\"\nsignature = \"91000400 94000003\"\n"
    );
    std::fs::write(locs.join("locations.toml"), loc).unwrap();
    std::fs::write(t.join("sites.def"), "HOS_SITE(t_one, \"t.one\")\n").unwrap();
    t
}

#[test]
fn writes_every_file_and_they_compile() {
    let dir = scratch("files");
    let o = options(&dir);
    let out = run(&o, &quiet()).unwrap();
    assert_eq!(out.how, How::Lifted);
    assert_eq!(out.functions, 2);
    assert_eq!(out.edited, 0);
    assert_eq!(out.units.len(), 2);
    let gen_dir = &o.gen_dir;
    for f in ["table.c", "imports.c", "image.c", "functions.txt", UNITS_FILE, KEY_FILE, "rt/a64.h", "rt/a64_rt.c"] {
        assert!(gen_dir.join(f).is_file(), "{f}");
    }
    let table = std::fs::read_to_string(gen_dir.join("table.c")).unwrap();
    assert!(table.contains("const uint32_t a64_fn_count = 5;"), "{table}");
    assert!(table.contains(&format!("void f_{HOOK:08x}(Ctx *A64_NOESC c) {{ TAILCALL(imp_hosted); }}")));
    let imports = std::fs::read_to_string(gen_dir.join("imports.c")).unwrap();
    assert!(imports.contains("nvn2_dispatch(c, \"nvnFoo\", k)") && imports.contains("\"_ZN2nn3svc3BarEv\", &seen"));
    assert!(!imports.contains("imp_hosted"));
    let image_c = std::fs::read_to_string(gen_dir.join("image.c")).unwrap();
    assert!(image_c.contains(&format!("hos_module_init[] = {{{F0:#x}ULL}}")) && image_c.contains("priority = 44"));
    let functions = std::fs::read_to_string(gen_dir.join("functions.txt")).unwrap();
    assert_eq!(functions, format!("{F0:08x} 3 lifted_{F0:08x}.ll\n{F1:08x} 3 lifted_{F1:08x}.ll\n"));
    if let Some(cc) = clang() {
        let rt = gen_dir.join("rt");
        for f in ["table.c", "imports.c", "image.c", "rt/a64_rt.c", "rt/a64_fp.c"] {
            compiles(&cc, &gen_dir.join(f), &rt);
        }
        for u in &out.units {
            compiles(&cc, &gen_dir.join(format!("{}.ll", u.name)), &rt);
        }
    }
}

#[test]
fn an_unchanged_lift_is_skipped_and_a_change_rewrites_its_units() {
    let dir = scratch("cache");
    let mut o = options(&dir);
    assert_eq!(run(&o, &quiet()).unwrap().how, How::Lifted);
    let again = run(&o, &quiet()).unwrap();
    assert_eq!(again.how, How::Unchanged);
    assert_eq!(again.units.len(), 2);

    // (a site in f1: its unit alone is lifted again, with the site's hook)
    o.tables = Some(site_tables(&dir, "entry"));
    let edited = run(&o, &quiet()).unwrap();
    assert_eq!((edited.how, edited.units_lifted, edited.edited), (How::Lifted, 1, 1));
    let unit = std::fs::read_to_string(o.gen_dir.join(format!("lifted_{F1:08x}.ll"))).unwrap();
    assert!(unit.contains("@hos_site_on_t_one"), "{unit}");
    let listed = std::fs::read_to_string(o.gen_dir.join(EDITS_FILE)).unwrap();
    assert!(listed.starts_with(&format!("{F1:08x} ")) && listed.trim_end().ends_with("site: t.one"), "{listed}");
    // (the site's form changed in its table: again f1's unit alone)
    o.tables = Some(site_tables(&dir, "return"));
    let moved = run(&o, &quiet()).unwrap();
    assert_eq!((moved.units_lifted, moved.units_written), (1, 1));
    let unit = std::fs::read_to_string(o.gen_dir.join(format!("lifted_{F1:08x}.ll"))).unwrap();
    assert!(unit.contains(&format!("define void @f_1{F1:08x}(")), "the body under its wrapper: {unit}");
    // (the host's list changed, its sites' tables not: the lift writes its HOS_VALUE symbols and checks its lines, so
    // the key holds it and the build lifts again)
    let t = o.tables.clone().unwrap();
    assert_eq!(run(&o, &quiet()).unwrap().how, How::Unchanged);
    std::fs::write(t.join("sites.def"), "HOS_SITE(t_one, \"t.one\")\nHOS_SITE(t_two, \"t.two\")\n").unwrap();
    assert_eq!(run(&o, &quiet()).unwrap().how, How::Lifted, "game/sites.def changed, the same key");

    // (a unit file damaged or removed is written again)
    o.tables = None;
    run(&o, &quiet()).unwrap();
    std::fs::remove_file(o.gen_dir.join(format!("lifted_{F0:08x}.ll"))).unwrap();
    let repaired = run(&o, &quiet()).unwrap();
    assert_eq!((repaired.how, repaired.units_lifted), (How::Lifted, 1));

    // (a unit lifted again to the same text: its file is left as it was, its time too)
    let unit = o.gen_dir.join(format!("lifted_{F1:08x}.ll"));
    let before = std::fs::metadata(&unit).unwrap().modified().unwrap();
    let list = std::fs::read_to_string(o.gen_dir.join(UNITS_FILE)).unwrap();
    let key = units::parse_list(&list)[&format!("lifted_{F1:08x}")].key.clone();
    std::fs::write(o.gen_dir.join(UNITS_FILE), list.replace(&key, "stale")).unwrap();
    o.force = true;
    let same = run(&o, &quiet()).unwrap();
    o.force = false;
    assert_eq!((same.units_lifted, same.units_written), (1, 0));
    assert_eq!(std::fs::metadata(&unit).unwrap().modified().unwrap(), before);

    // (an instruction of f1 changed, as an ExeFS patch does: f1's unit alone)
    let bin = o.image.join("image.bin");
    let mut mem = std::fs::read(&bin).unwrap();
    put(&mut mem, F1, &0x9100_0800u32.to_le_bytes()); // add x0, x0, #2
    std::fs::write(&bin, mem).unwrap();
    let patched = run(&o, &quiet()).unwrap();
    assert_eq!((patched.units_lifted, patched.units_written), (1, 1));

    // (another codegen option: every unit)
    o.codegen.polls = false;
    assert_eq!(run(&o, &quiet()).unwrap().units_lifted, 2);
}

#[test]
fn a_plain_lift_after_an_instrumented_one_lifts_every_unit_again() {
    let dir = scratch("instrumented");
    let mut o = options(&dir);
    o.profiling = Profiling::Generate;
    let generated = run(&o, &quiet()).unwrap();
    let unit = |u: &Listed| std::fs::read_to_string(o.gen_dir.join(format!("{}.ll", u.name))).unwrap();
    assert!(generated.units.iter().all(|u| unit(u).contains("@lsp.counts")), "every unit instrumented");
    // (the same gen/, the profile off: no unit, nor its content key and so its object, is kept from the instrumented
    // lift)
    o.profiling = Profiling::Off;
    let plain = run(&o, &quiet()).unwrap();
    assert_eq!((plain.how, plain.units_lifted), (How::Lifted, 2));
    for u in &plain.units {
        assert!(!unit(u).contains("@lsp."), "{} still instrumented", u.name);
        let before = generated.units.iter().find(|g| g.name == u.name).unwrap();
        assert_ne!(u.key, before.key, "{}: the unit key of the instrumented lift", u.name);
    }
    // (and back: an instrumented lift writes them all again)
    o.profiling = Profiling::Generate;
    let again = run(&o, &quiet()).unwrap();
    assert!(again.units.iter().all(|u| unit(u).contains("@lsp.counts")));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn without_the_texts_kept_a_unit_s_text_is_made_when_asked_the_same_as_its_file() {
    let dir = scratch("texts");
    let kept = options(&dir);
    let with_files = run(&kept, &quiet()).unwrap();
    let mut o = kept.clone();
    o.gen_dir = dir.join("gen-texts");
    o.keep_text = false;
    let (out, session) = run_with(&o, &quiet()).unwrap();
    assert_eq!(out.how, How::Lifted);
    assert_eq!(out.key, with_files.key, "the same lift");
    assert!(out.units.iter().all(Listed::is_pending), "listed by their keys, no texts made");
    let ll = |d: &Path| -> usize {
        std::fs::read_dir(d).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".ll")).count()
    };
    assert_eq!(ll(&o.gen_dir), 0, "no unit files");
    // (made from the lift's session, and from one worked out again: each the text the kept lift wrote)
    for texts in [Texts::new(o.clone(), session), Texts::new(o.clone(), None)] {
        for u in &with_files.units {
            let file = std::fs::read_to_string(kept.gen_dir.join(format!("{}.ll", u.name))).unwrap();
            assert_eq!(texts.text(&format!("{}.ll", u.name)).unwrap(), file);
        }
        texts.finish().unwrap();
    }
    assert!(texts_not_of_this_lift(&o));
    // (the list now holds each unit's content key, as the kept lift's does; the next lift is unchanged, makes nothing)
    let list = units::parse_list(&std::fs::read_to_string(o.gen_dir.join(UNITS_FILE)).unwrap());
    let kept_list = units::parse_list(&std::fs::read_to_string(kept.gen_dir.join(UNITS_FILE)).unwrap());
    assert_eq!(list, kept_list);
    let again = run(&o, &quiet()).unwrap();
    assert_eq!(again.how, How::Unchanged);
    // (a lift with the texts kept again writes them)
    o.keep_text = true;
    let back = run(&o, &quiet()).unwrap();
    assert_eq!((back.how, back.units_lifted), (How::Lifted, 2));
    assert_eq!(ll(&o.gen_dir), 2);
}

/// Whether asking for a text of a lift gen/ no longer holds is refused.
fn texts_not_of_this_lift(o: &LiftOptions) -> bool {
    let mut other = o.clone();
    other.codegen.polls = !other.codegen.polls;
    Texts::new(other, None).text(&format!("lifted_{F0:08x}.ll")).is_err()
}

#[test]
fn the_store_gives_a_lift_to_another_folder() {
    let dir = scratch("store");
    let mut o = options(&dir);
    o.store = Some(dir.join("store"));
    let first = run(&o, &quiet()).unwrap();
    o.gen_dir = dir.join("gen2");
    let second = run(&o, &quiet()).unwrap();
    assert_eq!(second.how, How::Restored);
    assert_eq!(second.key, first.key);
    for u in &first.units {
        let a = std::fs::read(dir.join("gen").join(format!("{}.ll", u.name))).unwrap();
        assert_eq!(a, std::fs::read(o.gen_dir.join(format!("{}.ll", u.name))).unwrap());
    }
    assert_eq!(run(&o, &quiet()).unwrap().how, How::Unchanged);
}

#[test]
fn a_site_table_with_no_sites_lifts_the_same_files() {
    // (parity gate 1's game-free half, docs/dev/reference/parity-gates.md: the files written with a site table present
    // and empty are byte for byte the files written with none, the key's file aside, and no function is edited)
    let dir = scratch("gate1");
    let bare = options(&dir.join("bare"));
    run(&bare, &quiet()).unwrap();
    let mut empty = options(&dir.join("empty"));
    let t = dir.join("tables");
    std::fs::create_dir_all(t.join("sites").join(BUILD)).unwrap();
    std::fs::write(t.join("sites").join("sites.toml"), "format = 2\n").unwrap();
    std::fs::write(t.join("sites").join(BUILD).join("locations.toml"), format!("format = 2\nbuild = \"{BUILD}\"\n"))
        .unwrap();
    std::fs::write(t.join("sites.def"), "").unwrap();
    empty.tables = Some(t);
    let out = run(&empty, &quiet()).unwrap();
    assert_eq!(out.edited, 0);
    let files = |dir: &Path| -> BTreeMap<String, Vec<u8>> {
        let mut all = BTreeMap::new();
        let mut todo = vec![dir.to_path_buf()];
        while let Some(d) = todo.pop() {
            for e in std::fs::read_dir(&d).unwrap() {
                let p = e.unwrap().path();
                if p.is_dir() {
                    todo.push(p);
                } else {
                    let rel = p.strip_prefix(dir).unwrap().to_string_lossy().replace('\\', "/");
                    if rel != KEY_FILE {
                        all.insert(rel, std::fs::read(&p).unwrap());
                    }
                }
            }
        }
        all
    };
    let (a, b) = (files(&bare.gen_dir), files(&empty.gen_dir));
    assert_eq!(a.keys().collect::<Vec<_>>(), b.keys().collect::<Vec<_>>(), "other files");
    for (name, bytes) in &a {
        assert!(&b[name] == bytes, "{name} differs with an empty site table");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_setjmp_owner_with_more_calls_than_a_slot_holds_stops_the_lift() {
    let dir = scratch("setjmp5");
    let o = options(&dir);
    let image = image::Image::load(&o.image).unwrap();
    let mut plan = discover(&o, &image).unwrap();
    // (four: each a return address of the slot)
    let four: Vec<u64> = (0..4).map(|i| F1 + 4 * i).collect();
    plan.setjmp_owners.insert(F1, four.clone());
    check_setjmp_owners(&plan).unwrap();
    let f = Program::new(&image, &plan, &::edits::Edits::new()).lift(F0).unwrap().body;
    assert!(
        f.to_string().contains(&format!("with setjmp ({:x}, {:x}, {:x}, {:x})", four[0], four[1], four[2], four[3]))
    );
    // (a synthetic owner of five: refused, by its name, not cut to four)
    plan.setjmp_owners.insert(F1, (0..5).map(|i| F1 + 4 * i).collect());
    let e = check_setjmp_owners(&plan).unwrap_err().to_string();
    assert!(e.contains(&format!("f_{F1:08x}")) && e.contains("5 setjmp calls"), "{e}");
    let lifted = Program::new(&image, &plan, &::edits::Edits::new()).lift(F0);
    assert_eq!(lifted.err(), Some(Skip::SetjmpReturns { owner: F1, count: 5 }));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_call_of_a_setjmp_owner_takes_a_host_setjmp() {
    let dir = scratch("setjmp");
    let o = options(&dir);
    let image = image::Image::load(&o.image).unwrap();
    let mut plan = discover(&o, &image).unwrap();
    plan.setjmp_owners.insert(F1, vec![F1 + 8]);
    let f = Program::new(&image, &plan, &::edits::Edits::new()).lift(F0).unwrap().body;
    assert!(f.to_string().contains(&format!("with setjmp ({:x}, 0, 0, 0)", F1 + 8)), "{f}");
    let mut m = llvm::Module::new(llvm::Options::default());
    m.add(&f, llvm::Runs::default());
    let text = m.finish();
    assert!(text.contains("call i32 @recomp_sj_setjmp(ptr") && text.contains("returns_twice"), "{text}");
    // (the host keeps the context's address, to find its slots by: not `nocapture`)
    assert!(text.contains("declare ptr @recomp_sj_push(ptr, i64, i64, i64, i64)"), "{text}");
    if let Some(cc) = clang() {
        let path = dir.join("setjmp.ll");
        std::fs::write(&path, text).unwrap();
        compiles(&cc, &path, &dir);
    }
}

#[test]
fn a_host_store_on_the_gpu_bitmap_marks_when_its_last_page_is_the_gpu_s() {
    // (A64_MARK as the lifted code marks: a store from a page the GPU does not map into one it does marks both)
    let Some(cc) = clang() else { return };
    let d = scratch("mark-bitmap");
    let rt = d.join("rt");
    std::fs::create_dir_all(&rt).unwrap();
    let o = llvm::Options { mark_bitmap: true, dirty_pages: 4096, ..llvm::Options::default() };
    std::fs::write(rt.join("a64_config.h"), files::config_h(&o)).unwrap();
    std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../rt/a64.h"), rt.join("a64.h")).unwrap();
    let c = d.join("m.c");
    std::fs::write(
        &c,
        "#include \"a64.h\"\n#include <stdint.h>\nuint8_t a64_dirty[A64_DIRTY_PAGES];\n\
         uint8_t a64_gpu_pages[A64_DIRTY_PAGES / 8];\n\
         int main(void) {\n    a64_gpu_pages[0] = 2; /* page 1 the GPU's, page 0 not */\n\
             A64_MARK(0x0f00, 0x200); /* from page 0 into page 1 */\n\
             A64_MARK(0x2f00, 0x200); /* pages 2 and 3, neither the GPU's */\n\
             return !(a64_dirty[0] && a64_dirty[1] && !a64_dirty[2] && !a64_dirty[3]);\n}\n",
    )
    .unwrap();
    let exe = d.join("m");
    let r = Command::new(&cc).args(["-O1", "-mcx16", "-I"]).arg(&rt).arg(&c).arg("-o").arg(&exe).output().unwrap();
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    assert!(Command::new(&exe).status().unwrap().success(), "both pages marked, and only those");
    let _ = std::fs::remove_dir_all(&d);
}

/// A lift of `o`, and what its log said (text).
fn logged(o: &LiftOptions) -> (LiftOutcome, String) {
    #[derive(Clone)]
    struct Buf(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Buf {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let buf = Buf(Arc::new(Mutex::new(Vec::new())));
    let out = run(o, &Reporter::to(Format::Text, Box::new(buf.clone()))).unwrap();
    let text = String::from_utf8_lossy(&buf.0.lock().unwrap()).into_owned();
    (out, text)
}

#[test]
fn the_hot_split_is_in_the_key_only_when_on() {
    let dir = scratch("hot-split");
    let mut o = options(&dir);
    // (the options' own value: off. The build's switch is on by default and sets it,
    // build_driver::stages::lift_options; longshot-builder's tests/hot_split.rs checks that default)
    assert_eq!(o.hot_split, None, "LiftOptions::new: off until the build sets it");
    // (off, the options' text is a lift's without the option, so no unit's key moves)
    assert_eq!(
        codegen_text(&o),
        format!("{:?} mark_each={} no_simplify={} split={:?}", o.codegen, o.mark_each, o.no_simplify, o.split)
    );
    // (a profile of the made-up build: f0 ran most and is hot, f1 ran once; their words as image_dir has them)
    let hash = profile::code_hash([0x9400_0004, 0x9100_0400, 0xd65f_03c0]);
    let f1_hash = profile::code_hash([0x9100_0400, 0x9400_0003, 0xd65f_03c0]);
    let profile = dir.join("guest.profile");
    let text = format!(
        "{} 1 build {BUILD}\nf {F0:x} {hash:016x} 1000\nb {F0:x} 1000\nf {F1:x} {f1_hash:016x} 1\nb {F1:x} 1\n",
        profile::MAGIC
    );
    std::fs::write(&profile, text).unwrap();
    o.profiling = Profiling::Use { path: profile, share: 0.5, max: 4000 };
    let text = |o: &LiftOptions, name: &str| std::fs::read_to_string(o.gen_dir.join(format!("{name}.ll"))).unwrap();
    let by_name =
        |units: &[Listed]| -> BTreeMap<String, Listed> { units.iter().map(|u| (u.name.clone(), u.clone())).collect() };
    let hot = format!("lifted_hot_{F0:08x}");
    let off = run(&o, &quiet()).unwrap();
    let off_units = by_name(&off.units);
    assert!(off_units.contains_key(&hot), "f0 in a hot unit: {:?}", off_units.keys());
    let off_texts: BTreeMap<String, String> = off_units.keys().map(|n| (n.clone(), text(&o, n))).collect();
    let key_file = std::fs::read_to_string(o.gen_dir.join(KEY_FILE)).unwrap();
    assert_eq!(hot_split_of(&o.gen_dir), Some(None), "off: no line in the key file: {key_file}");
    assert_eq!(hot_split_of(&dir.join("nowhere")), None);
    // (on: the lift's key moves, and among the units' keys the hot unit's alone: the others' texts are the same either
    // way. These functions have no branch, so the hot unit's text is the same too: the switch adds weights to branches
    // never taken alone, llvm's hotsplit_tests)
    o.hot_split = Some(BTreeSet::new());
    let on = run(&o, &quiet()).unwrap();
    assert_ne!(on.key, off.key);
    assert_eq!(on.units_lifted, 1, "the hot unit alone lifted again");
    for u in &on.units {
        if u.name == hot {
            assert_ne!(u.key, off_units[&u.name].key, "{}", u.name);
        } else {
            assert_eq!(u.key, off_units[&u.name].key, "{}: not a hot unit, its key as off", u.name);
        }
        assert_eq!(text(&o, &u.name), off_texts[&u.name], "{}", u.name);
    }
    assert_eq!(hot_split_of(&o.gen_dir), Some(Some(BTreeSet::new())));
    // (f0 left out: another key for the lift and for f0's hot unit; f1, no hot function, left out: the units' keys as
    // on, the lift's not: it holds the whole list)
    let on_units = by_name(&on.units);
    o.hot_split = Some(BTreeSet::from([F1]));
    let f1_left = run(&o, &quiet()).unwrap();
    assert_ne!(f1_left.key, on.key);
    for u in &f1_left.units {
        assert_eq!(u.key, on_units[&u.name].key, "{}", u.name);
    }
    o.hot_split = Some(BTreeSet::from([F0]));
    let left = run(&o, &quiet()).unwrap();
    assert_ne!(left.key, on.key);
    assert_ne!(by_name(&left.units)[&hot].key, on_units[&hot].key);
    // (and not the off key either: a left-out unit's text is not off's, the guard's weights are in it)
    assert_ne!(by_name(&left.units)[&hot].key, off_units[&hot].key);
    assert_eq!(hot_split_of(&o.gen_dir), Some(Some(BTreeSet::from([F0]))));
    // (and off again: the first lift's key and units)
    o.hot_split = None;
    let back = run(&o, &quiet()).unwrap();
    assert_eq!(back.key, off.key);
    assert_eq!(by_name(&back.units), off_units);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn with_loop_polls_loops_and_jumps_out_poll_and_code_that_runs_once_does_not() {
    let dir = scratch("loop_polls");
    let mut o = options(&dir);
    let polls = |o: &LiftOptions, last: u32| {
        // (the image is the same for both settings of the part, so a key without it would keep the first's unit)
        let bin = o.image.join("image.bin");
        let mut mem = std::fs::read(&bin).unwrap();
        // f0: `b 2f; 1: ret; 2: <last>; ret`
        for (i, w) in [0x1400_0002u32, 0xd65f_03c0, last, 0xd65f_03c0].into_iter().enumerate() {
            put(&mut mem, F0 + 4 * i as u64, &w.to_le_bytes());
        }
        std::fs::write(&bin, mem).unwrap();
        run(o, &quiet()).unwrap();
        let unit = std::fs::read_to_string(o.gen_dir.join(format!("lifted_{F0:08x}.ll"))).unwrap();
        unit.matches("call void @a64_poll_cur()").count()
    };
    for (name, last, want) in [
        ("b 1b: code that runs once", 0x17ff_ffff, [1, 0]),
        ("cbnz x0, 2b: a loop", 0xb500_0000, [1, 1]),
        ("br x0: a jump that may come back", 0xd61f_0000, [0, 1]),
    ] {
        for (on, want) in [false, true].into_iter().zip(want) {
            o.codegen.slim.loop_polls = on;
            assert_eq!(polls(&o, last), want, "{name}, loop_polls {on}");
        }
    }
    // f0: `bl f1; ret` (the call makes f1 a function), f1: `b f0`, a tail call down
    let bin = o.image.join("image.bin");
    let mut mem = std::fs::read(&bin).unwrap();
    for (pc, w) in [(F0, 0x9400_0004u32), (F0 + 4, 0xd65f_03c0), (F1, 0x17ff_fffc)] {
        put(&mut mem, pc, &w.to_le_bytes());
    }
    std::fs::write(&bin, mem).unwrap();
    for (on, want) in [(false, 0), (true, 1)] {
        o.codegen.slim.loop_polls = on;
        run(&o, &quiet()).unwrap();
        let unit = std::fs::read_to_string(o.gen_dir.join(format!("lifted_{F1:08x}.ll"))).unwrap();
        assert!(unit.contains(&format!("musttail call void @f_{F0:08x}(")), "{unit}");
        assert_eq!(unit.matches("call void @a64_poll_cur()").count(), want, "a tail call down, loop_polls {on}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The image with f0: `x9 = 5; bl f1; x9 = 6; ret` and f1: `<f1's first word>; ret`, as `o` reads it.
fn summary_image(o: &LiftOptions, f1_first: u32) {
    let bin = o.image.join("image.bin");
    let mut mem = std::fs::read(&bin).unwrap();
    for (pc, w) in [
        (F0, 0xd280_00a9u32),   // mov x9, #5
        (F0 + 4, 0x9400_0003),  // bl f1
        (F0 + 8, 0xd280_00c9),  // mov x9, #6
        (F0 + 12, 0xd65f_03c0), // ret
        (F1, f1_first),
        (F1 + 4, 0xd65f_03c0), // ret
    ] {
        put(&mut mem, pc, &w.to_le_bytes());
    }
    std::fs::write(&bin, mem).unwrap();
}

#[test]
fn a_caller_is_lifted_again_when_its_callee_stops_giving_a_register_back() {
    let dir = scratch("summaries-changes");
    let mut o = options(&dir);
    o.codegen.slim = llvm::Slim::ON;
    let unit0 = || std::fs::read_to_string(o.gen_dir.join(format!("lifted_{F0:08x}.ll"))).unwrap();
    let lift = |f1_first: u32| {
        summary_image(&o, f1_first);
        // (f0: x19 = 5; bl f1; x0 = x19; ret)
        let bin = o.image.join("image.bin");
        let mut mem = std::fs::read(&bin).unwrap();
        put(&mut mem, F0, &0xd280_00b3u32.to_le_bytes());
        put(&mut mem, F0 + 8, &0xaa13_03e0u32.to_le_bytes());
        std::fs::write(&bin, mem).unwrap();
        run(&o, &quiet()).unwrap().units_lifted
    };
    lift(0xd280_0029); // mov x9, #1
    let before = unit0();
    assert_eq!(lift(0xd280_0033), 2, "mov x19, #1: f1's unit and its caller's"); // (nothing else of f1's is new to f0)
    assert_ne!(unit0(), before, "x19 read back after the call");
}

/// The units of `code` in place of the image's, by address, where main's unwind table has the functions `spans`, `label`
/// is an entry, and a mod's module has the code at 0x800.
fn cut_units(
    name: &str,
    code: &[(u64, u32)],
    spans: &[std::ops::Range<u64>],
    label: u64,
) -> impl Fn(u64) -> String + use<> {
    let dir = scratch(name);
    let mut o = options(&dir);
    o.codegen.slim = llvm::Slim::ON;
    let json = o.image.join("image.json");
    let module = format!(
        r#"}}, {{"name": "mod0.subsdk9", "base": {0}, "size": 1024, "build_id": "", "init": 0,
            "segments": [{{"name": ".text", "addr": {1}, "size": 64}}]}}],
            "entries": [{label}], "hooks"#,
        BASE + 0x800,
        BASE + 0x810,
    );
    let text = std::fs::read_to_string(&json).unwrap();
    let (head, tail) = text.split_once("\"hooks").unwrap();
    let head = head.trim_end().trim_end_matches("}],");
    std::fs::write(&json, format!("{head}{module}{tail}")).unwrap();
    let bin = o.image.join("image.bin");
    let mut mem = std::fs::read(&bin).unwrap();
    for &(pc, w) in code {
        put(&mut mem, pc, &w.to_le_bytes());
    }
    // (the module's MOD0 at 0xa00, its empty dynamic section 0x20 after; main's .eh_frame_hdr at 0x280, its FDEs from 0x2c0)
    put(&mut mem, BASE + 0x804, &0x200u32.to_le_bytes());
    put(&mut mem, BASE + 0xa00, b"MOD0");
    put(&mut mem, BASE + 0xa04, &0x20u32.to_le_bytes());
    let mut words = |at: u64, words: &[u32]| {
        for (i, w) in words.iter().enumerate() {
            put(&mut mem, BASE + at + 4 * i as u64, &w.to_le_bytes());
        }
    };
    let count = spans.len() as u32;
    words(0x210, &[0x80, 0x8c + 8 * count]);
    words(0x280, &[0x3B03_1B01, 0, count]);
    for (i, span) in (0u32..).zip(spans) {
        let (start, size, fde) = ((span.start - BASE) as u32, (span.end - span.start) as u32, 0x2c0 + 16 * i);
        words(0x28c + 8 * u64::from(i), &[start.wrapping_sub(0x280), fde - 0x280]);
        words(fde.into(), &[12, 1, start.wrapping_sub(fde + 8), size]);
    }
    std::fs::write(&bin, mem).unwrap();
    run(&o, &quiet()).unwrap();
    move |at| std::fs::read_to_string(o.gen_dir.join(format!("lifted_{at:08x}.ll"))).unwrap()
}

/// One function in the unwind table.
fn one(span: std::ops::Range<u64>) -> Vec<std::ops::Range<u64>> {
    std::iter::once(span).collect()
}

/// The place of X`n` in the context, as a unit writes it.
fn place(n: u32) -> String {
    format!("ptr %c, i64 {}\n", 8 * n)
}

#[test]
fn a_function_that_jumps_into_its_own_middle_leaves_every_register_there() {
    // (f0: x9 = 5; br x1, to x, a label whose address data holds. x: x0 = x9 + 1; ret)
    let code = [(F0, 0xd280_00a9), (F0 + 4, 0xd61f_0020), (F0 + 8, 0x9100_0520), (F0 + 12, 0xd65f_03c0)];
    let unit = cut_units("cut-scratch", &code, &one(F0..F0 + 16), F0 + 8);
    assert!(unit(F0).contains(&place(9)), "x9 is not stored for the code at x: {}", unit(F0));

    // (f1: x19 = 5; bl c; x0 = x19; ret. c: saves x19 and x30; x19 = x0; br x1, to x. x: x0 = x19 + 1; loads them back;
    // ret. What x loads back is what f1 finds in the context: c stores nothing over it)
    let (c, x) = (BASE + 0x80, BASE + 0x8c);
    let code = [
        (F1, 0xd280_00b3),
        (F1 + 4, 0x9400_0017),
        (F1 + 8, 0xaa13_03e0),
        (F1 + 12, 0xd65f_03c0),
        (c, 0xa9bf_7bf3),
        (c + 4, 0xaa00_03f3),
        (c + 8, 0xd61f_0020),
        (x, 0x9100_0660),
        (x + 4, 0xa8c1_7bf3),
        (x + 8, 0xd65f_03c0),
    ];
    let unit = cut_units("cut-own", &code, &one(c..c + 0x18), x);
    let text = unit(c);
    let body = &text[text.find(&format!("define void @f_{c:08x}(")).unwrap()..];
    let body = &body[..body.find("\n}").unwrap()];
    assert_eq!(body.matches(&place(19)).count(), 2, "x19 loaded once and stored once, for x: {body}");
}

#[test]
fn a_caller_reads_again_what_a_cut_function_may_not_give_back() {
    // (f1: x19 = 5; bl c; x0 = x19; ret. c: x19 = x0; br x1, to x, a label. x: x0 = x19 + 1; ret, x19 as c left it)
    let (c, x) = (BASE + 0x80, BASE + 0x88);
    let code = [
        (F1, 0xd280_00b3),
        (F1 + 4, 0x9400_0017),
        (F1 + 8, 0xaa13_03e0),
        (F1 + 12, 0xd65f_03c0),
        (c, 0xaa00_03f3),
        (c + 4, 0xd61f_0020),
        (x, 0x9100_0660),
        (x + 4, 0xd65f_03c0),
    ];
    let text = cut_units("cut-caller", &code, &one(c..c + 0x10), x)(F1);
    let (_, after) = text.split_once(&format!("call void @f_{c:08x}(")).unwrap();
    let (after, _) = after.split_once("\n}").unwrap();
    let again = |l: &str| l.trim_start().starts_with("store ") && l.ends_with(", ptr %r.x19");
    assert!(after.lines().any(again), "x19 is not read again after the call: {text}");
}

#[test]
fn a_host_function_only_a_cut_function_calls_is_known() {
    // (c: x9 = 5; bl HOOK; br x1, to x, a label. x: ret)
    let (c, x) = (BASE + 0x80, BASE + 0x8c);
    let bl = 0x9400_0000 | (((HOOK.wrapping_sub(c + 4)) >> 2) as u32 & 0x03ff_ffff);
    // (f1 calls it in the made-up program: not here)
    let code = [(F1 + 4, 0xd65f_03c0), (c, 0xd280_00a9), (c + 4, bl), (c + 8, 0xd61f_0020), (x, 0xd65f_03c0)];
    let unit = cut_units("cut-host", &code, &one(c..c + 0x10), x);
    assert!(unit(c).contains(&format!("call void @f_{HOOK:08x}(")), "{}", unit(c));
}

#[test]
fn a_function_nested_in_another_does_not_hide_its_label() {
    // (c: x9 = 5; br x1, to x, a label. n: ret, a function of its own inside c's. x: x0 = x9 + 1; ret)
    let (c, n, x) = (BASE + 0x80, BASE + 0x88, BASE + 0x8c);
    let code = [(c, 0xd280_00a9), (c + 4, 0xd61f_0020), (n, 0xd65f_03c0), (x, 0x9100_0520), (x + 4, 0xd65f_03c0)];
    let unit = cut_units("cut-nested", &code, &[c..c + 0x14, n..n + 4], x);
    assert!(unit(c).contains(&place(9)), "x9 is not stored for the code at x: {}", unit(c));
}

#[test]
fn a_mod_that_jumps_back_into_a_function_leaves_every_register_there() {
    // (f0: x9 = 5; b module. module: x3 = x4 + 0x18; br x3, to x, in f0. x: x0 = x9 + 1; ret)
    let module = BASE + 0x810;
    let code = [
        (F0, 0xd280_00a9),
        (F0 + 4, 0x1400_0000 | ((module - F0 - 4) / 4) as u32),
        (F0 + 8, 0x9100_0520),
        (F0 + 12, 0xd65f_03c0),
        (module, 0x5280_0302),
        (module + 4, 0x72a0_0002),
        (module + 8, 0x8b02_0083),
        (module + 12, 0xd61f_0060),
    ];
    // (and where main's unwind table does not have f0)
    for (name, span) in [("cut-mod", F0..F0 + 16), ("cut-mod-loose", BASE + 0x80..BASE + 0x84)] {
        let unit = cut_units(name, &code, &one(span), module);
        assert!(unit(F0).contains(&place(9)), "{name}: x9 is not stored for the code at x: {}", unit(F0));
    }
}

#[test]
fn a_host_function_that_looks_at_a_kept_register_or_never_returns_is_known_by_its_name() {
    // (f0: x19 = 5; bl f1; x0 = x19; ret. f1: x19 = 6; bl HOOK; ret)
    let units = |symbol: &str| {
        let dir = scratch(&format!("host-{symbol}"));
        let mut o = options(&dir);
        o.codegen.slim = llvm::Slim::ON;
        for file in [o.image.join("image.json"), dir.join("host/a.c")] {
            let text = std::fs::read_to_string(&file).unwrap();
            assert!(text.contains("imp_hosted"));
            std::fs::write(&file, text.replace("imp_hosted", &format!("imp_{symbol}"))).unwrap();
        }
        let bin = o.image.join("image.bin");
        let mut mem = std::fs::read(&bin).unwrap();
        for (pc, w) in [
            (F0, 0xd280_00b3u32),
            (F0 + 4, 0x9400_0003),
            (F0 + 8, 0xaa13_03e0),
            (F0 + 12, 0xd65f_03c0),
            (F1, 0xd280_00d3),
        ] {
            put(&mut mem, pc, &w.to_le_bytes());
        }
        std::fs::write(&bin, mem).unwrap();
        run(&o, &quiet()).unwrap();
        let unit = |at: u64| std::fs::read_to_string(o.gen_dir.join(format!("lifted_{at:08x}.ll"))).unwrap();
        (unit(F0), unit(F1))
    };
    let passed = format!("ptr %c, i64 {}", 19 * 8);
    for (symbol, looks, returns) in [
        ("hosted", false, true),
        ("_ZN2nn2os13GetSystemTickEv", true, true),
        ("_ZN2nn4diag6detail9AbortImplEv", false, false),
        ("_ZN2nn6detail21UnexpectedDefaultImplEv", false, false),
    ] {
        let (f0, f1) = units(symbol);
        let before = f1.split(&format!("call void @f_{HOOK:08x}(")).next().unwrap();
        assert_eq!(before.contains(&passed), looks, "{symbol}: x19 stored for it: {f1}");
        // (f1 gives x19 back to no one if it does not return)
        let after = f0.split(&format!("call void @f_{F1:08x}(")).nth(1).unwrap();
        let read = after.lines().any(|l| l.contains("store") && l.ends_with("ptr %r.x19"));
        assert_eq!(read, returns, "{symbol}: x19 read back after f1: {f0}");
    }
}

/// The lines of `function`'s definition in `unit` that store to the context before its call of f1.
fn stores_before_the_call(unit: &str, function: &str) -> usize {
    let body = &unit[unit.find(&format!("define void @{function}(")).unwrap()..];
    let body = &body[..body.find("\n}").unwrap()];
    let call = body.find(&format!("@f_{F1:08x}(")).unwrap_or_else(|| panic!("no call of f1 in {function}: {body}"));
    body[..call].lines().filter(|l| l.trim_start().starts_with("store ")).count()
}

#[test]
fn a_caller_is_lifted_again_with_a_store_when_its_callee_starts_reading_a_register() {
    let dir = scratch("summaries");
    let mut o = options(&dir);
    o.codegen.slim = llvm::Slim::ON;
    let add_x0 = 0x9100_0400; // add x0, x0, #1: f1 reads x0, not x9
    let add_x9 = 0x9100_0520; // add x0, x9, #1: f1 reads x9
    let unit0 = || std::fs::read_to_string(o.gen_dir.join(format!("lifted_{F0:08x}.ll"))).unwrap();
    summary_image(&o, add_x0);
    assert_eq!(run(&o, &quiet()).unwrap().how, How::Lifted);
    let f0 = format!("f_{F0:08x}");
    let before = stores_before_the_call(&unit0(), &f0);
    // (f1 alone changed: f0's unit too, with x9 stored for its call)
    summary_image(&o, add_x9);
    let out = run(&o, &quiet()).unwrap();
    assert_eq!(out.units_lifted, 2, "f1's unit and its caller's");
    assert!(stores_before_the_call(&unit0(), &f0) > before, "x9 stored before the call: {}", unit0());

    // (the call in a switch's version alone: f0 as built has a nop there, the game's own word is the call)
    let nop = 0xd503_201fu32;
    let mut table = String::from("# test\nswitch\t0\ta/mod\n");
    for (i, (game, on)) in 0x9400_0003u32.to_le_bytes().into_iter().zip(nop.to_le_bytes()).enumerate() {
        let off = F0 + 4 - BASE + i as u64;
        table.push_str(&format!("write\t{off:x}\t{game:02x}\tgame\nwrite\t{off:x}\t{on:02x}\t0\n"));
    }
    o.switches = switches::Switches::parse(&table).unwrap();
    summary_image(&o, add_x0);
    let mut mem = std::fs::read(o.image.join("image.bin")).unwrap();
    put(&mut mem, F0 + 4, &nop.to_le_bytes());
    std::fs::write(o.image.join("image.bin"), &mem).unwrap();
    run(&o, &quiet()).unwrap();
    let version = mir::version_symbol(F0, 0);
    let before = stores_before_the_call(&unit0(), &version);
    put(&mut mem, F1, &add_x9.to_le_bytes());
    std::fs::write(o.image.join("image.bin"), &mem).unwrap();
    let out = run(&o, &quiet()).unwrap();
    assert_eq!(out.units_lifted, 2, "f1's unit and the unit of the version that calls it");
    assert!(stores_before_the_call(&unit0(), &version) > before, "x9 stored before the version's call: {}", unit0());
    if let Some(cc) = clang() {
        for u in &out.units {
            compiles(&cc, &o.gen_dir.join(format!("{}.ll", u.name)), &o.gen_dir.join("rt"));
        }
    }
}

#[test]
fn dynamic_denormals_set_beside_fp_native_keys_as_fp_native_alone() {
    let dir = scratch("fpenv-key");
    let mut o = options(&dir);
    let off = codegen_text(&o);
    o.fp_native = true;
    let native = codegen_text(&o);
    assert_ne!(native, off, "fp_native makes the units' denormal mode dynamic");
    o.codegen.dynamic_denormals = true;
    assert_eq!(codegen_text(&o), native, "the same units, the same key");
    let _ = std::fs::remove_dir_all(&dir);
}
