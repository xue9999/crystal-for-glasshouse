use glow::{HasContext, NativeProgram, ProgramBinary};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::hash_map::DefaultHasher;
use std::ffi::c_void;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::hash::{Hash, Hasher};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::time::{Instant, SystemTime};

use crate::{milliseconds, Result};

const FILE: &str = "crystal.bin";
const SCHEMA: u32 = 1;
const MAX_HEADER: usize = 1024 * 1024;
const MAX_BINARY: usize = 16 * 1024 * 1024;
const MAX_FORMATS: i32 = 256;

type GetProgramBinary = unsafe extern "system" fn(u32, i32, *mut i32, *mut u32, *mut c_void);

#[derive(Debug, Deserialize, PartialEq, Serialize)]
struct Inputs<'a> {
    schema: u32,
    driver: [String; 4],
    #[serde(borrow)]
    vertex: Cow<'a, str>,
    #[serde(borrow)]
    fragment: Cow<'a, str>,
}

#[derive(Deserialize, Serialize)]
struct Header<I> {
    inputs: I,
    format: u32,
    length: usize,
    checksum: u64,
}

#[derive(Serialize)]
pub struct Report {
    stage: &'static str,
    state: &'static str,
    formats: Vec<u32>,
    format: Option<u32>,
    binary_bytes: Option<usize>,
    saved: bool,
    source_link_ms: Option<f64>,
    load_ms: Option<f64>,
    save_ms: Option<f64>,
    errors: Vec<String>,
}

pub struct ProgramCache {
    query_binary: Option<GetProgramBinary>,
    report: Report,
}

impl ProgramCache {
    pub unsafe fn new(
        enabled: bool,
        gl: &glow::Context,
        proc_address: impl Fn(&str) -> *const c_void,
    ) -> Self {
        let mut cache = Self {
            query_binary: None,
            report: Report {
                stage: "crystal_program_cache",
                state: if enabled { "unsupported" } else { "disabled" },
                formats: Vec::new(),
                format: None,
                binary_bytes: None,
                saved: false,
                source_link_ms: None,
                load_ms: None,
                save_ms: None,
                errors: Vec::new(),
            },
        };
        if !enabled {
            return cache;
        }

        let query_binary = proc_address("glGetProgramBinary");
        if query_binary.is_null()
            || proc_address("glProgramBinary").is_null()
            || proc_address("glProgramParameteri").is_null()
        {
            cache
                .report
                .errors
                .push("Missing GLES program binary entry point".into());
            return cache;
        }
        let count = gl.get_parameter_i32(glow::NUM_PROGRAM_BINARY_FORMATS);
        let error = gl.get_error();
        if count == 0 && error == glow::NO_ERROR {
            return cache;
        }
        if !(1..=MAX_FORMATS).contains(&count) || error != glow::NO_ERROR {
            cache.report.errors.push(format!(
                "Invalid GLES program binary format count {count}: GL error 0x{error:x}"
            ));
            return cache;
        }
        let mut formats = vec![0; count as usize];
        gl.get_parameter_i32_slice(glow::PROGRAM_BINARY_FORMATS, &mut formats);
        let error = gl.get_error();
        if error != glow::NO_ERROR {
            cache.report.errors.push(format!(
                "Could not enumerate GLES program binary formats: GL error 0x{error:x}"
            ));
            return cache;
        }
        cache.report.formats = formats.into_iter().map(|format| format as u32).collect();
        cache.report.state = "missing";
        cache.query_binary = Some(std::mem::transmute::<*const c_void, GetProgramBinary>(
            query_binary,
        ));
        cache
    }

    pub fn report(&self) -> &Report {
        &self.report
    }

    /// Both program paths enter the same renderer initialization after linking.
    pub unsafe fn link(
        &mut self,
        gl: &glow::Context,
        vertex: &str,
        fragment: &str,
        packaged: &Path,
        mut link_source: impl FnMut(bool) -> Result<(NativeProgram, Option<u32>)>,
    ) -> Result<NativeProgram> {
        let Some(query_binary) = self.query_binary else {
            let start = Instant::now();
            let result = link_source(false);
            self.report.source_link_ms = Some(milliseconds(start.elapsed()));
            return result.map(|(program, _)| program);
        };

        let inputs = Inputs {
            schema: SCHEMA,
            driver: [
                glow::VENDOR,
                glow::RENDERER,
                glow::VERSION,
                glow::SHADING_LANGUAGE_VERSION,
            ]
            .map(|name| gl.get_parameter_string(name)),
            vertex: Cow::Borrowed(vertex),
            fragment: Cow::Borrowed(fragment),
        };
        let cache_root =
            std::env::temp_dir().join(format!("glasshouse-crystal-{}", effective_uid()));
        let directory = cache_root.as_path();
        let path = directory.join(FILE);
        let start = Instant::now();
        let lookup = private_directory(directory).and_then(|()| {
            load(&path, &inputs, &self.report.formats)
                .and_then(|binary| load_program(gl, &binary).map(|program| (program, binary)))
        });
        self.report.load_ms = Some(milliseconds(start.elapsed()));
        match lookup {
            Ok((program, binary)) => {
                self.report.state = "hit";
                self.report.format = Some(binary.format);
                self.report.binary_bytes = Some(binary.buffer.len());
                return Ok(program);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                self.report.state = "rejected";
                self.report.errors.push(format!("load: {error}"));
            }
        }

        let start = Instant::now();
        match File::open(packaged)
            .and_then(|file| read_binary(file, &inputs, &self.report.formats))
            .and_then(|binary| load_program(gl, &binary).map(|program| (program, binary)))
        {
            Ok((program, binary)) => {
                self.report.state = "packaged";
                self.report.format = Some(binary.format);
                self.report.binary_bytes = Some(binary.buffer.len());
                self.report.load_ms =
                    Some(self.report.load_ms.unwrap_or_default() + milliseconds(start.elapsed()));
                return Ok(program);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => self.report.errors.push(format!("packaged: {error}")),
        }

        let start = Instant::now();
        let (program, hint_error) = match link_source(true) {
            Ok(linked) => linked,
            Err(error) => {
                self.report
                    .errors
                    .push(format!("hinted source link: {error}"));
                let result = link_source(false);
                self.report.source_link_ms = Some(milliseconds(start.elapsed()));
                return result.map(|(program, _)| program);
            }
        };
        self.report.source_link_ms = Some(milliseconds(start.elapsed()));
        if let Some(error) = hint_error {
            self.report.errors.push(format!(
                "GLES declined the retrievable binary hint: GL error 0x{error:x}"
            ));
            return Ok(program);
        }
        let start = Instant::now();
        let result = extract(gl, program, query_binary, &self.report.formats).and_then(|binary| {
            self.report.format = Some(binary.format);
            self.report.binary_bytes = Some(binary.buffer.len());
            save(directory, &path, &inputs, &binary)
        });
        self.report.save_ms = Some(milliseconds(start.elapsed()));
        match result {
            Ok(()) => self.report.saved = true,
            Err(error) => self.report.errors.push(format!("save: {error}")),
        }
        Ok(program)
    }
}

unsafe fn load_program(gl: &glow::Context, binary: &ProgramBinary) -> io::Result<NativeProgram> {
    let program = gl.create_program().map_err(io::Error::other)?;
    gl.program_binary(program, binary);
    let error = gl.get_error();
    if error == glow::NO_ERROR && gl.get_program_link_status(program) {
        return Ok(program);
    }
    let detail = gl.get_program_info_log(program);
    gl.delete_program(program);
    Err(io::Error::other(format!(
        "GLES rejected the Crystal binary: GL error 0x{error:x}: {detail}"
    )))
}

unsafe fn extract(
    gl: &glow::Context,
    program: NativeProgram,
    query_binary: GetProgramBinary,
    formats: &[u32],
) -> io::Result<ProgramBinary> {
    let bound = gl.get_program_parameter_i32(program, glow::PROGRAM_BINARY_LENGTH);
    let error = gl.get_error();
    if !(1..=MAX_BINARY as i32).contains(&bound) || error != glow::NO_ERROR {
        return Err(io::Error::other(format!(
            "Invalid Crystal program binary size {bound}: GL error 0x{error:x}"
        )));
    }
    let mut buffer = vec![0; bound as usize];
    let mut length = 0;
    let mut format = 0;
    query_binary(
        program.0.get(),
        bound,
        &mut length,
        &mut format,
        buffer.as_mut_ptr().cast(),
    );
    let error = gl.get_error();
    if !(1..=bound).contains(&length) || !formats.contains(&format) || error != glow::NO_ERROR {
        return Err(io::Error::other(format!(
            "Invalid Crystal binary length {length} or format {format}: GL error 0x{error:x}"
        )));
    }
    buffer.truncate(length as usize);
    Ok(ProgramBinary { buffer, format })
}

fn checksum(bytes: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

fn effective_uid() -> u32 {
    unsafe extern "C" {
        fn geteuid() -> u32;
    }
    unsafe { geteuid() }
}

fn private(metadata: &fs::Metadata) -> bool {
    metadata.uid() == effective_uid() && metadata.mode() & 0o077 == 0
}

fn private_directory(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.is_dir() && private(&metadata) {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Cache directory must be private",
        ))
    }
}

fn load(path: &Path, inputs: &Inputs<'_>, formats: &[u32]) -> io::Result<ProgramBinary> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() || !private(&metadata) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Cache file must be private",
        ));
    }
    let file = File::open(path)?;
    if !file.metadata()?.is_file() || !private(&file.metadata()?) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Cache file must be private",
        ));
    }
    read_binary(file, inputs, formats)
}

fn read_binary(mut file: File, inputs: &Inputs<'_>, formats: &[u32]) -> io::Result<ProgramBinary> {
    let metadata = file.metadata()?;
    let mut prefix = [0; 4];
    file.read_exact(&mut prefix)?;
    let header_length = u32::from_le_bytes(prefix) as usize;
    if header_length == 0 || header_length > MAX_HEADER {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid binary header length",
        ));
    }
    let mut header_bytes = vec![0; header_length];
    file.read_exact(&mut header_bytes)?;
    let header: Header<Inputs<'_>> =
        serde_json::from_slice(&header_bytes).map_err(io::Error::other)?;
    if &header.inputs != inputs
        || !formats.contains(&header.format)
        || !(1..=MAX_BINARY).contains(&header.length)
        || metadata.len() != (4 + header_length + header.length) as u64
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Incompatible cache entry",
        ));
    }
    let mut buffer = vec![0; header.length];
    file.read_exact(&mut buffer)?;
    if checksum(&buffer) != header.checksum {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid binary checksum",
        ));
    }
    Ok(ProgramBinary {
        buffer,
        format: header.format,
    })
}

fn save(
    directory: &Path,
    path: &Path,
    inputs: &Inputs<'_>,
    binary: &ProgramBinary,
) -> io::Result<()> {
    match DirBuilder::new().mode(0o700).create(directory) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    private_directory(directory)?;
    let header = serde_json::to_vec(&Header {
        inputs,
        format: binary.format,
        length: binary.buffer.len(),
        checksum: checksum(&binary.buffer),
    })
    .map_err(io::Error::other)?;
    if header.len() > MAX_HEADER {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Binary header exceeds size limit",
        ));
    }
    let stamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_nanos();
    let temporary = directory.join(format!(".crystal.{}.{}", std::process::id(), stamp));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)?;
    let result = (|| {
        file.write_all(&(header.len() as u32).to_le_bytes())?;
        file.write_all(&header)?;
        file.write_all(&binary.buffer)?;
        file.sync_all()?;
        fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Seek, SeekFrom};

    #[test]
    fn binary_round_trip_rejects_mismatched_or_damaged_entries() -> io::Result<()> {
        let stamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_nanos();
        let directory =
            std::env::temp_dir().join(format!("liquid-glass-cache-{}-{stamp}", std::process::id()));
        let path = directory.join(FILE);
        let input = |fragment| Inputs {
            schema: SCHEMA,
            driver: ["vendor", "renderer", "version", "GLSL"].map(String::from),
            vertex: Cow::Borrowed("#version 300 es\nvoid main() {}\n"),
            fragment: Cow::Borrowed(fragment),
        };
        let inputs = input("#version 300 es\nvoid main() {}\n");
        let binary = ProgramBinary {
            format: 36,
            buffer: vec![0, 128, 255],
        };
        let result = (|| {
            save(&directory, &path, &inputs, &binary)?;
            let loaded = load(&path, &inputs, &[36])?;
            assert_eq!(loaded.buffer, binary.buffer);
            assert_eq!(loaded.format, binary.format);
            assert!(load(&path, &input("changed"), &[36]).is_err());
            assert!(load(&path, &inputs, &[37]).is_err());

            let mut file = OpenOptions::new().write(true).open(&path)?;
            file.seek(SeekFrom::End(-1))?;
            file.write_all(&[240])?;
            assert!(load(&path, &inputs, &[36]).is_err());
            Ok(())
        })();
        let cleanup = fs::remove_dir_all(directory);
        result.and(cleanup)
    }
}
