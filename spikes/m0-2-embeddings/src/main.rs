use std::{
    env,
    ffi::{CString, c_char, c_int, c_void},
    io::{self, BufReader, BufWriter, Read, Write},
    slice,
};

const WIDTH: usize = 512;
const DOCUMENT_PROMPT: &str = "title: none | text: ";
const QUERY_PROMPT: &str = "task: search result | query: ";

unsafe extern "C" {
    fn spike_init(libs: *const c_char);
    fn spike_load(path: *const c_char) -> *mut c_void;
    fn spike_context(
        model: *mut c_void,
        length: c_int,
        threads: c_int,
        flash: bool,
        swa: bool,
    ) -> *mut c_void;
    fn spike_embed(
        model: *mut c_void,
        ctx: *mut c_void,
        text: *const c_char,
        bytes: c_int,
        limit: c_int,
        used: *mut c_int,
    ) -> *const f32;
    fn llama_free(ctx: *mut c_void);
    fn llama_model_free(model: *mut c_void);
}

struct Model(*mut c_void);
impl Drop for Model {
    fn drop(&mut self) {
        unsafe { llama_model_free(self.0) };
    }
}

struct Context(*mut c_void);
impl Drop for Context {
    fn drop(&mut self) {
        unsafe { llama_free(self.0) };
    }
}

// Input: D/Q byte, u32 little-endian length and unprompted UTF-8 bytes.
// Output: u32 evaluated token count and 512 little-endian float32 dimensions.
fn main() -> io::Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let [path, threads, flash, swa] = args.as_slice() else {
        panic!("usage: m0-2-embeddings MODEL THREADS FLASH_AUTO SLIDING_WINDOW");
    };
    let threads: i32 = threads.parse().expect("thread count");
    assert!((1..=4).contains(&threads));
    let path = CString::new(path.as_str()).unwrap();
    let libs = CString::new(env!("LLAMA_LIB_DIR")).unwrap();
    unsafe { spike_init(libs.as_ptr()) };
    let model = unsafe { spike_load(path.as_ptr()) };
    assert!(!model.is_null(), "model load failed");
    let model = Model(model);
    let context = |length| {
        let ptr =
            unsafe { spike_context(model.0, length, threads, flash == "true", swa == "true") };
        assert!(!ptr.is_null(), "context load failed");
        Context(ptr)
    };
    let documents = context(1024);
    let queries = context(512);

    let mut input = BufReader::new(io::stdin().lock());
    let mut output = BufWriter::new(io::stdout().lock());
    output.write_all(b"READY\n")?;
    output.flush()?;
    let mut command = [0];
    while input.read(&mut command)? != 0 {
        let mut length = [0; 4];
        input.read_exact(&mut length)?;
        let mut text = vec![0; u32::from_le_bytes(length) as usize];
        input.read_exact(&mut text)?;
        let (prefix, ctx, limit) = match command[0] {
            b'D' => (DOCUMENT_PROMPT, &documents, 1024),
            b'Q' => (QUERY_PROMPT, &queries, 512),
            _ => panic!("unknown command"),
        };
        let text = format!("{prefix}{}", String::from_utf8(text).expect("UTF-8"));
        let mut used = 0;
        let raw = unsafe {
            spike_embed(
                model.0,
                ctx.0,
                text.as_ptr().cast(),
                text.len().try_into().unwrap(),
                limit,
                &mut used,
            )
        };
        assert!(!raw.is_null(), "no embedding");
        let raw = unsafe { slice::from_raw_parts(raw, WIDTH) };
        let norm = raw
            .iter()
            .map(|&x| f64::from(x).powi(2))
            .sum::<f64>()
            .sqrt();
        assert!(norm.is_finite() && norm > 0.0, "invalid embedding norm");
        output.write_all(&(used as u32).to_le_bytes())?;
        for &x in raw {
            output.write_all(&((f64::from(x) / norm) as f32).to_le_bytes())?;
        }
        output.flush()?;
    }
    Ok(())
}
