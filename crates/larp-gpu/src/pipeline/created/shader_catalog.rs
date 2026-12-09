//! Read containers into owned buffers and move them to the shared registry.
use super::*;
type Entry = (blake3::Hash, Vec<u8>, Option<Arc<Shader>>);

#[derive(Default)]
pub(crate) struct OwnedListedShaders(HashMap<String, Entry>);

impl OwnedListedShaders {
    pub(crate) fn open() -> Self {
        let Some(dir) = super::super::blobs::dir() else {return Self::default();};
        match Self::read_file(&dir.join(SHADERS_FILE)) {
            Ok(index) => index,
            Err(error) => {
                tracing::warn!(%error,"shader catalog: read failed");
                Self::default()
            }
        }
    }
    fn read_file(path: &Path) -> io::Result<Self> {
        let file = match File::open(path) {
            Ok(file)=>file,
            Err(e) if e.kind()==io::ErrorKind::NotFound=>return Ok(Self::default()),
            Err(e)=>return Err(e),
        };
        let length = file.metadata()?.len();
        Self::read(BufReader::with_capacity(CATALOG_BUFFER_CAPACITY,file),length)
    }
    fn read(mut input: impl Read, length: u64) -> io::Result<Self> {
        let mut index = Self::default();
        let mut tag = [0; SHADERS_TAG.len()];
        if length < tag.len() as u64 || !read_complete(&mut input,&mut tag)? || &tag != SHADERS_TAG {
            return Ok(index);
        }
        let mut whole = tag.len() as u64;
        let mut raw = [0;4];
        while length.saturating_sub(whole)>=4 && read_complete(&mut input,&mut raw)? {
            let len = u32::from_le_bytes(raw) as usize;
            if len as u64 > length-whole-4 {break;}
            let mut bytes=Vec::new();
            bytes.try_reserve_exact(len).map_err(io::Error::other)?;
            bytes.resize(len,0);
            if !read_complete(&mut input,&mut bytes)? {break;}
            let full=blake3::hash(&bytes);
            index.0.insert(full.to_hex()[..16].to_owned(),(full,bytes,None));
            whole+=4+len as u64;
        }
        Ok(index)
    }
    pub(crate) fn resolve(&mut self,stage:&'static str,short:&str)->Option<Arc<Shader>> {
        let (full,bytes,held)=self.0.get_mut(short)?;
        Some(held.get_or_insert_with(||{
            let owned=std::mem::take(bytes);
            super::super::shader_hashed_with(stage,*full,||owned)
        }).clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn owned_shader_moves_payload_and_shares_result(){
        let bytes=b"owned catalog regression shader V12.8";
        let mut file=SHADERS_TAG.to_vec();
        file.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        file.extend_from_slice(bytes);
        file.extend_from_slice(&u32::MAX.to_le_bytes());
        let mut index=OwnedListedShaders::read(file.as_slice(),file.len() as u64).unwrap();
        assert_eq!(index.0.len(),1);
        let key=blake3::hash(bytes).to_hex()[..16].to_owned();
        let ptr=index.0[&key].1.as_ptr();
        let first=index.resolve("pixel",&key).unwrap();
        assert_eq!(first.container,bytes);
        assert_eq!(first.container.as_ptr(),ptr);
        assert_eq!(index.0[&key].1.capacity(),0);
        assert!(Arc::ptr_eq(&first,&index.resolve("pixel",&key).unwrap()));
        assert!(index.resolve("pixel","missing").is_none());
    }
    #[test]
    fn owned_reader_matches_slice_index_on_truncation(){
        let mut file=SHADERS_TAG.to_vec();
        for bytes in [b"test one".as_slice(),b"test two",b"test one"] {
            file.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            file.extend_from_slice(bytes);
        }
        for end in 0..=file.len(){
            let bytes=&file[..end];
            let expected=ListedShaders::new(bytes);
            let actual=OwnedListedShaders::read(bytes,end as u64).unwrap();
            assert_eq!(actual.0.len(),expected.0.len());
            for (key,(hash,data,_)) in &actual.0 {
                let (old_hash,old_data,_)=&expected.0[key];
                assert_eq!(hash,old_hash);
                assert_eq!(data.as_slice(),*old_data);
            }
        }
    }
}
