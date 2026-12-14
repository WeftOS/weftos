//! Moving blobs: loose objects (large files) and pack objects (many small files).
use crate::common::*;
use crate::s3::{cas_write, S3};
use rayon::prelude::*;
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Fetch `need` into `dest(hash)`. `locs` says which are packed; the rest are loose.
/// A pack holding two or more wanted blobs is fetched whole; one wanted blob is a range request.
pub fn fetch(s3: &S3, locs: &BTreeMap<String, Loc>, need: &[String], dest: &(dyn Fn(&str) -> PathBuf + Sync), threads: usize) -> Res<usize> {
    let mut by_pack: BTreeMap<&str, Vec<(&String, &Loc)>> = BTreeMap::new();
    let mut loose: Vec<&String> = Vec::new();
    for h in need {
        match locs.get(h) {
            Some(l) => by_pack.entry(l.pack.as_str()).or_default().push((h, l)),
            None => loose.push(h),
        }
    }
    enum Task<'a> {
        Loose(&'a String),
        Pack(&'a str, Vec<(&'a String, &'a Loc)>),
    }
    let mut tasks: Vec<Task> = loose.into_iter().map(Task::Loose).collect();
    tasks.extend(by_pack.into_iter().map(|(p, v)| Task::Pack(p, v)));
    let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build()?;
    let r: Res<Vec<usize>> = pool.install(|| {
        tasks
            .par_iter()
            .map(|t| match t {
                Task::Loose(h) => {
                    s3.get_to(h, &dest(h))?;
                    Ok(1)
                }
                Task::Pack(pack, items) => {
                    let (whole, base) = if items.len() >= 2 {
                        (s3.get_pack(pack, None)?, 0u64)
                    } else {
                        let l = items[0].1;
                        (s3.get_pack(pack, Some((l.off, l.off + l.len)))?, l.off)
                    };
                    for (h, l) in items {
                        let a = (l.off - base) as usize;
                        let b = a + l.len as usize;
                        let data = whole.get(a..b).ok_or("pack shorter than its index")?;
                        if shake_bytes(&[data]) != **h {
                            return err(format!("blob {h} fails its hash (pack {pack})"));
                        }
                        cas_write(&dest(h), data)?;
                    }
                    Ok(items.len())
                }
            })
            .collect()
    });
    Ok(r?.into_iter().sum())
}
