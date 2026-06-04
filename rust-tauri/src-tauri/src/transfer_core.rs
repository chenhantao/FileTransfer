use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, Read, Write},
    net::TcpStream,
    path::{Component, Path, PathBuf},
};

const BUFFER_SIZE: usize = 64 * 1024;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct FileHeader {
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceivedFile {
    pub path: PathBuf,
    pub size: u64,
    pub sha256: String,
}

pub fn send_file(stream: &mut TcpStream, source_path: &Path) -> io::Result<FileHeader> {
    send_file_with_progress(stream, source_path, |_, _| Ok(()))
}

pub fn send_file_with_progress<F>(
    stream: &mut TcpStream,
    source_path: &Path,
    mut on_progress: F,
) -> io::Result<FileHeader>
where
    F: FnMut(u64, u64) -> io::Result<()>,
{
    let metadata = fs::metadata(source_path)?;
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "source path is not a file",
        ));
    }

    let file_name = source_path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid source filename"))?
        .to_string();

    let sha256 = hash_file(source_path)?;
    let header = FileHeader {
        name: file_name,
        size: metadata.len(),
        sha256,
    };

    let header_json = serde_json::to_string(&header)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    stream.write_all(header_json.as_bytes())?;
    stream.write_all(b"\n")?;

    let total_size = metadata.len();
    let mut transferred = 0_u64;
    on_progress(transferred, total_size)?;

    let mut file = File::open(source_path)?;
    let mut buffer = [0_u8; BUFFER_SIZE];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        stream.write_all(&buffer[..read])?;
        transferred += read as u64;
        on_progress(transferred, total_size)?;
    }
    stream.flush()?;

    Ok(header)
}

pub fn receive_file(stream: &mut TcpStream, destination_dir: &Path) -> io::Result<ReceivedFile> {
    receive_file_with_progress(stream, destination_dir, |_, _| Ok(()))
}

pub fn receive_file_with_progress<F>(
    stream: &mut TcpStream,
    destination_dir: &Path,
    mut on_progress: F,
) -> io::Result<ReceivedFile>
where
    F: FnMut(u64, u64) -> io::Result<()>,
{
    fs::create_dir_all(destination_dir)?;

    let mut reader = BufReader::new(stream);
    let mut header_line = String::new();
    reader.read_line(&mut header_line)?;
    let header: FileHeader = serde_json::from_str(&header_line)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;

    let safe_name = sanitize_filename(&header.name)?;
    let (temp_destination, mut output) = create_unique_temp_file(destination_dir, &safe_name)?;
    let mut hasher = Sha256::new();
    let mut remaining = header.size;
    let mut transferred = 0_u64;
    let mut buffer = [0_u8; BUFFER_SIZE];
    on_progress(transferred, header.size)?;

    let receive_result = (|| {
        while remaining > 0 {
            let max_read = remaining.min(BUFFER_SIZE as u64) as usize;
            let read = reader.read(&mut buffer[..max_read])?;
            if read == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "stream ended before file was complete",
                ));
            }
            output.write_all(&buffer[..read])?;
            hasher.update(&buffer[..read]);
            remaining -= read as u64;
            transferred += read as u64;
            on_progress(transferred, header.size)?;
        }

        output.flush()?;
        Ok(())
    })();

    if let Err(err) = receive_result {
        let _ = fs::remove_file(&temp_destination);
        return Err(err);
    }

    let actual_hash = hex_digest(hasher.finalize().as_slice());
    if actual_hash != header.sha256 {
        let _ = fs::remove_file(&temp_destination);
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "received file hash does not match header",
        ));
    }

    drop(output);
    let destination = persist_temp_file(destination_dir, &safe_name, &temp_destination)?;

    Ok(ReceivedFile {
        path: destination,
        size: header.size,
        sha256: actual_hash,
    })
}

pub fn sanitize_filename(name: &str) -> io::Result<String> {
    let path = Path::new(name);
    let mut components = path.components();
    let Some(Component::Normal(component)) = components.next() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "filename is empty or invalid",
        ));
    };

    if components.next().is_some() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "nested or absolute paths are not allowed",
        ));
    }

    let filename = component
        .to_str()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "filename is not UTF-8"))?;

    if filename == "." || filename == ".." || filename.contains('/') || filename.contains('\\') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unsafe filename",
        ));
    }

    Ok(filename.to_string())
}

pub fn available_path(destination_dir: &Path, filename: &str) -> io::Result<PathBuf> {
    let filename = sanitize_filename(filename)?;
    let candidate = destination_dir.join(&filename);
    if !candidate.exists() {
        return Ok(candidate);
    }

    let path = Path::new(&filename);
    let stem = path
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("file");
    let extension = path.extension().and_then(|value| value.to_str());

    for index in 1..10_000 {
        let next_name = match extension {
            Some(extension) => format!("{stem} ({index}).{extension}"),
            None => format!("{stem} ({index})"),
        };
        let next_path = destination_dir.join(next_name);
        if !next_path.exists() {
            return Ok(next_path);
        }
    }

    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not find an available filename",
    ))
}

fn create_unique_temp_file(destination_dir: &Path, filename: &str) -> io::Result<(PathBuf, File)> {
    let filename = sanitize_filename(filename)?;

    for index in 0..10_000 {
        let temp_name = format!("{filename}.{}.{}.part", uuid::Uuid::new_v4(), index);
        let temp_path = destination_dir.join(temp_name);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)
        {
            Ok(file) => return Ok((temp_path, file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }

    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not create a unique destination file",
    ))
}

fn persist_temp_file(
    destination_dir: &Path,
    filename: &str,
    temp_path: &Path,
) -> io::Result<PathBuf> {
    let filename = sanitize_filename(filename)?;
    let path = Path::new(&filename);
    let stem = path
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("file");
    let extension = path.extension().and_then(|value| value.to_str());

    for index in 0..10_000 {
        let final_name = if index == 0 {
            filename.clone()
        } else {
            match extension {
                Some(extension) => format!("{stem} ({index}).{extension}"),
                None => format!("{stem} ({index})"),
            }
        };
        let final_path = destination_dir.join(final_name);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&final_path)
        {
            Ok(mut final_file) => {
                if let Err(err) = copy_temp_to_final(temp_path, &mut final_file) {
                    let _ = fs::remove_file(&final_path);
                    let _ = fs::remove_file(temp_path);
                    return Err(err);
                }
                fs::remove_file(temp_path)?;
                return Ok(final_path);
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                let _ = fs::remove_file(temp_path);
                return Err(err);
            }
        }
    }

    let _ = fs::remove_file(temp_path);
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not persist file without overwriting an existing file",
    ))
}

fn copy_temp_to_final(temp_path: &Path, final_file: &mut File) -> io::Result<()> {
    let mut temp_file = File::open(temp_path)?;
    io::copy(&mut temp_file, final_file)?;
    final_file.flush()
}

pub fn hash_file(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; BUFFER_SIZE];

    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }

    Ok(hex_digest(hasher.finalize().as_slice()))
}

fn hex_digest(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::Write,
        net::TcpListener,
        thread,
        time::{SystemTime, UNIX_EPOCH},
    };
    use uuid::Uuid;

    #[test]
    fn transfer_small_file_roundtrip() {
        roundtrip_file("hello.txt", b"hello from filetransfer".to_vec());
    }

    #[test]
    fn transfer_empty_file_roundtrip() {
        roundtrip_file("empty.txt", Vec::new());
    }

    #[test]
    fn transfer_large_file_roundtrip() {
        let data = (0..(2 * 1024 * 1024))
            .map(|index| (index % 251) as u8)
            .collect::<Vec<_>>();
        roundtrip_file("large.bin", data);
    }

    #[test]
    fn reject_path_traversal_filename() {
        assert!(sanitize_filename("../../evil.txt").is_err());
        assert!(sanitize_filename("nested/evil.txt").is_err());
        assert!(sanitize_filename(r"nested\evil.txt").is_err());
    }

    #[test]
    fn auto_rename_existing_file() {
        let dir = TestDir::new();
        fs::write(dir.path().join("demo.txt"), b"existing").unwrap();

        let available = available_path(dir.path(), "demo.txt").unwrap();
        assert_eq!(available.file_name().unwrap(), "demo (1).txt");
    }

    #[test]
    fn receive_does_not_overwrite_existing_file() {
        let dir = TestDir::new();
        let source_dir = dir.path().join("source");
        let receiver_dir = dir.path().join("received");
        fs::create_dir_all(&source_dir).unwrap();
        fs::create_dir_all(&receiver_dir).unwrap();

        let source_path = source_dir.join("demo.txt");
        fs::write(&source_path, b"new file").unwrap();
        fs::write(receiver_dir.join("demo.txt"), b"existing").unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let receiver = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut stream = stream;
            receive_file(&mut stream, &receiver_dir).unwrap()
        });

        let mut stream = TcpStream::connect(address).unwrap();
        send_file(&mut stream, &source_path).unwrap();
        let received = receiver.join().unwrap();

        assert_eq!(received.path.file_name().unwrap(), "demo (1).txt");
        assert_eq!(
            fs::read(dir.path().join("received/demo.txt")).unwrap(),
            b"existing"
        );
        assert_eq!(fs::read(received.path).unwrap(), b"new file");
    }

    #[test]
    fn hash_mismatch_is_reported() {
        let dir = TestDir::new();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();

        let receiver_dir = dir.path().join("received");
        let receiver = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut stream = stream;
            receive_file(&mut stream, &receiver_dir)
        });

        let mut stream = TcpStream::connect(address).unwrap();
        let header = FileHeader {
            name: "bad.txt".to_string(),
            size: 3,
            sha256: "not-the-real-hash".to_string(),
        };
        writeln!(stream, "{}", serde_json::to_string(&header).unwrap()).unwrap();
        stream.write_all(b"bad").unwrap();
        stream.flush().unwrap();

        let result = receiver.join().unwrap();
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn interrupted_receive_removes_temp_file() {
        let dir = TestDir::new();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();

        let receiver_dir = dir.path().join("received");
        let receiver_dir_for_assert = receiver_dir.clone();
        let receiver = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut stream = stream;
            receive_file(&mut stream, &receiver_dir)
        });

        let mut stream = TcpStream::connect(address).unwrap();
        let header = FileHeader {
            name: "partial.txt".to_string(),
            size: 10,
            sha256: "irrelevant".to_string(),
        };
        writeln!(stream, "{}", serde_json::to_string(&header).unwrap()).unwrap();
        stream.write_all(b"nope").unwrap();
        drop(stream);

        let result = receiver.join().unwrap();
        assert!(result.is_err());
        let files = fs::read_dir(receiver_dir_for_assert)
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert!(files.is_empty());
    }

    fn roundtrip_file(filename: &str, data: Vec<u8>) {
        let dir = TestDir::new();
        let source_dir = dir.path().join("source");
        let receiver_dir = dir.path().join("received");
        fs::create_dir_all(&source_dir).unwrap();
        let source_path = source_dir.join(filename);
        fs::write(&source_path, &data).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let receiver = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut stream = stream;
            receive_file(&mut stream, &receiver_dir).unwrap()
        });

        let mut stream = TcpStream::connect(address).unwrap();
        let sent = send_file(&mut stream, &source_path).unwrap();
        let received = receiver.join().unwrap();

        assert_eq!(sent.size, data.len() as u64);
        assert_eq!(sent.sha256, received.sha256);
        assert_eq!(fs::read(received.path).unwrap(), data);
    }

    struct TestDir {
        path: PathBuf,
    }

    impl TestDir {
        fn new() -> Self {
            let timestamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir()
                .join(format!("filetransfer-test-{timestamp}-{}", Uuid::new_v4()));
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}
