//! Sequential reading of the append-only pipeline catalog.
use super::*;

pub(super) fn visit_file(path: &Path, visit: impl FnMut(Listed)) -> io::Result<u64> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error),
    };
    // A concurrent append belongs to the next snapshot.
    let length = file.metadata()?.len();
    visit_reader(BufReader::with_capacity(CATALOG_BUFFER_CAPACITY, file), length, visit)
}

fn visit_reader(mut input: impl Read, length: u64, mut visit: impl FnMut(Listed)) -> io::Result<u64> {
    let mut tag = [0; TAG.len()];
    if length < TAG.len() as u64 || !read_complete(&mut input, &mut tag)? || &tag != TAG {
        return Ok(0);
    }
    let mut whole = TAG.len() as u64;
    let mut body = Vec::new();
    let mut raw = [0; 4];
    while length.saturating_sub(whole) >= 4 && read_complete(&mut input, &mut raw)? {
        let len = u32::from_le_bytes(raw) as usize;
        if len as u64 > length - whole - 4 { break; }
        // No allocation based on a torn length larger than the snapshot.
        if len > body.len() {
            body.try_reserve(len - body.len()).map_err(io::Error::other)?;
        }
        body.resize(len, 0);
        if !read_complete(&mut input, &mut body)? { break; }
        let Some(record) = listed(&body) else { break; };
        whole += 4 + len as u64;
        visit(record);
    }
    Ok(whole)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn streaming_matches_slice_for_every_truncated_prefix() {
        let mut file = TAG.to_vec();
        for body in [&[0,0][..], &[0,1,42,0,0,0,3,0,0,0,1,2,3], &[0,0], &[1,255]] {
            file.extend_from_slice(&(body.len() as u32).to_le_bytes());
            file.extend_from_slice(body);
        }
        for end in 0..=file.len() {
            let bytes = &file[..end];
            let mut old = Vec::new();
            let mut new = Vec::new();
            let a = visit_listed(bytes, |r| old.push(r.shaders));
            let b = visit_reader(bytes, end as u64, |r| new.push(r.shaders)).unwrap();
            assert_eq!((a,old),(b,new),"prefix {end}");
        }
    }

    #[test]
    fn snapshot_excludes_appended_records_and_rejects_oversized_length() {
        let mut bytes = TAG.to_vec();
        bytes.extend_from_slice(&2u32.to_le_bytes());
        bytes.extend_from_slice(&[0,0]);
        let end = bytes.len() as u64;
        bytes.extend_from_slice(&2u32.to_le_bytes());
        bytes.extend_from_slice(&[0,0]);
        let mut count = 0;
        assert_eq!(visit_reader(bytes.as_slice(),end, |_| count+=1).unwrap(),end);
        assert_eq!(count,1);
        bytes.truncate(end as usize);
        bytes.extend_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(visit_reader(bytes.as_slice(),bytes.len() as u64, |_| {}).unwrap(),end);
    }

    #[test]
    #[ignore = "real catalog timing; set LARP_LIST_BENCH_DIR"]
    fn compare_disk_catalog_reader() {
        let dir = std::env::var_os("LARP_LIST_BENCH_DIR").expect("catalog path");
        let path = std::path::PathBuf::from(dir).join(FILE);
        let mut expected = None;
        let mut times = [Vec::new(),Vec::new()];
        for run in 0..6 {
            for mode in [run%2,1-run%2] {
                let start = std::time::Instant::now();
                let mut count = 0;
                let mut digest = blake3::Hasher::new();
                let consume = |r: Listed| {count += 1; digest.update(r.key().as_bytes());};
                let whole = if mode == 0 {
                    visit_listed(&std::fs::read(&path).unwrap(),consume)
                } else {
                    visit_file(&path,consume).unwrap()
                };
                let elapsed = start.elapsed().as_secs_f64()*1000.0;
                assert!(count>0);
                let result = (whole,count,digest.finalize());
                assert_eq!(*expected.get_or_insert(result),result);
                if run>0 {times[mode].push(elapsed);}
            }
        }
        for (mode,values) in times.iter_mut().enumerate() {
            values.sort_by(f64::total_cmp);
            println!("catalog reader {} median_ms={:.3} range={:.3}..{:.3}",
                if mode==0 {"whole"} else {"stream"},values[2],values[0],values[4]);
        }
        let (whole,count,_) = expected.unwrap();
        println!("catalog records={count} valid_bytes={whole} file_bytes={}",std::fs::metadata(path).unwrap().len());
    }
}
