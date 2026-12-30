use crate::{library::Res, transfer::*};
use std::{
    path::Path,
    sync::{atomic::Ordering::Relaxed, Arc},
    thread,
};
pub fn tests(dir: &Path, port: u16) -> Res<()> {
    let make = |k: &str| {
        Job::make(
            &format!("http://127.0.0.1:{port}/{k}"),
            dir.to_str().unwrap(),
            "test",
            "",
            "",
        )
    };
    let main = make("range")?;
    let p = Arc::new(Progress::default());
    let control = p.clone();
    let paused = main.clone();
    let join = thread::spawn(move || run(&paused, control, Arc::new(Limit::new(4096)), 1, 0));
    for _ in 0..400 {
        if p.done.load(Relaxed) > 400000 || join.is_finished() {
            break;
        }
        thread::sleep(std::time::Duration::from_millis(20));
    }
    p.pause.store(true, Relaxed);
    let e = join.join().unwrap();
    if e.as_ref().err().map(|s| s.as_str()) != Some("Paused") || p.done.load(Relaxed) == 0 {
        return Err(format!("Pause failed {e:?}"));
    }
    let data = dir.join("jobs.dat");
    crate::vault::save(&data, &main)?;
    let mut recovered: Job = crate::vault::read(&data)?;
    let sha = std::env::args().nth(3).unwrap();
    recovered.checksum = sha.clone();
    let perform = |job: &Job, n| {
        run(
            job,
            Arc::new(Progress::default()),
            Arc::new(Limit::new(0)),
            n,
            1,
        )
    };
    let a = perform(&recovered, 1)?;
    assert_eq!(a.hash, sha);
    let b = perform(&make("range")?, 4)?;
    assert_eq!(b.hash, sha);
    assert_ne!(a.file, b.file);
    let mut bad = make("wrong")?;
    bad.checksum = "2".repeat(64);
    assert!(perform(&bad, 1).unwrap_err().contains("SHA-256"));
    assert!(perform(&make("html")?, 1)
        .unwrap_err()
        .contains("Plugin required"));
    assert!(perform(&make("unsafe")?, 1)
        .unwrap_err()
        .contains("redirect"));
    assert!(perform(&make("broken")?, 1).is_err());
    assert_eq!(perform(&make("redirect")?, 2)?.hash, sha);
    assert_eq!(perform(&make("norange")?, 4)?.hash, sha);
    assert_eq!(perform(&make("retry")?, 1)?.hash, sha);
    assert_eq!(perform(&make("chunked")?, 1)?.hash, sha);
    assert!(perform(&make("badrange")?, 2).is_err());
    Ok(())
}
