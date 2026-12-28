//! `.cbz` ZIP 만들기·검증·기존 파일과의 일치 확인.
//!
//! 이 모듈은 ZIP 형식만 다룬다. staging 폴더와 최종 경로의 소유 확인·이름
//! 바꾸기·정리는 [`crate::staging`]과 `engine.rs`가 맡는다. 모든 항목은 압축하지
//! 않은 `Stored` 방식이고, 항목의 크기가 4GiB를 넘거나 항목 수가 65535를 넘어도
//! 쓸 수 있도록 각 항목에 ZIP64 확장 필드를 쓴다. `zip` 크레이트는 항목 수와
//! 중앙 디렉터리 크기가 경계를 넘으면 ZIP64 종료 레코드도 자동으로 쓴다.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;

use zip::result::ZipError;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::error::{EngineError, ErrorCode};

const WRITE_CHUNK_SIZE: usize = 64 * 1024;

/// staging 폴더 안에서 만드는 중인 `.cbz`의 고정 이름.
///
/// 최종 `.cbz` 이름은 출력 이름 규칙으로 정하지만, 이 임시 파일은 이 작업만
/// 소유한 staging 폴더 안에 있고 이름이 `.cbz.part`로 끝나면 되므로 짧은 고정
/// 이름을 써서 경로 길이 예산에 여유를 둔다.
pub(crate) const PART_FILE_NAME: &str = "archive.cbz.part";

/// 검증에서 기대하는 한 항목. 순서가 있는 목록 전체를 비교한다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ArchiveEntry {
    pub(crate) name: String,
    pub(crate) byte_count: u64,
    pub(crate) crc32: u32,
}

impl ArchiveEntry {
    pub(crate) fn from_bytes(name: &str, bytes: &[u8]) -> Self {
        Self {
            name: name.to_string(),
            byte_count: bytes.len() as u64,
            crc32: crc32fast::hash(bytes),
        }
    }
}

/// 아카이브에 넣을 항목의 원본.
pub(crate) enum ArchiveSource<'a> {
    /// staging의 **Slide** 파일. 기록된 크기와 `CRC-32`를 실제 내용과 비교한다.
    Slide {
        path: &'a Path,
        index: u32,
        filename: &'a str,
        byte_count: u64,
        crc32: u32,
    },
    /// 엔진이 만든 **Metadata Sidecar** 바이트.
    Bytes { name: &'a str, bytes: &'a [u8] },
}

impl ArchiveSource<'_> {
    fn entry(&self) -> ArchiveEntry {
        match self {
            Self::Slide {
                filename,
                byte_count,
                crc32,
                ..
            } => ArchiveEntry {
                name: (*filename).to_string(),
                byte_count: *byte_count,
                crc32: *crc32,
            },
            Self::Bytes { name, bytes } => ArchiveEntry::from_bytes(name, bytes),
        }
    }
}

/// `.cbz` 만들기 또는 검증이 실패한 이유.
#[derive(Debug)]
pub(crate) enum ArchiveError {
    /// 일시정지·취소·종료로 만들기나 검증을 멈췄다.
    Cancelled,
    /// staging의 **Slide**가 기록된 내용과 다르다. 그 Slide만 다시 받아야 한다.
    SlideMismatch {
        index: u32,
        filename: String,
        detail: String,
    },
    /// 아카이브 내용이 기대한 이름·개수·크기·`CRC-32`와 다르다.
    Mismatch(String),
    /// 파일을 열거나 쓰고 읽는 중의 실패.
    Io(EngineError),
}

fn archive_io_error(message: String, path: &Path) -> ArchiveError {
    ArchiveError::Io(
        EngineError::new(ErrorCode::IoError, message).with_path(path.to_string_lossy()),
    )
}

fn zip_read_error(error: ZipError, path: &Path, context: &str) -> ArchiveError {
    match error {
        ZipError::Io(error) if error.kind() == io::ErrorKind::InvalidData => {
            ArchiveError::Mismatch(format!("{context}: {error}"))
        }
        ZipError::Io(error) => {
            archive_io_error(format!("{context} at {}: {error}", path.display()), path)
        }
        other => ArchiveError::Mismatch(format!("{context}: {other}")),
    }
}

/// 빈 `.cbz.part`를 새로 만들고 모든 항목을 `Stored`·ZIP64로 쓴 뒤, 파일을 닫고
/// 다시 열어 기대한 이름·개수·크기·`CRC-32`와 실제 내용을 모두 확인한다.
///
/// `cancel`이 참을 돌려주면 쓰기나 읽기를 청크 사이에서 멈추고
/// [`ArchiveError::Cancelled`]를 돌려준다. 부분 파일의 정리는 호출자가 한다.
/// 파일은 새 이름으로만 만들며 기존 파일을 덮어쓰지 않는다.
pub(crate) fn build_and_verify(
    part_path: &Path,
    sources: &[ArchiveSource<'_>],
    cancel: &dyn Fn() -> bool,
) -> Result<(), ArchiveError> {
    let expected = sources.iter().map(ArchiveSource::entry).collect::<Vec<_>>();
    if cancel() {
        return Err(ArchiveError::Cancelled);
    }
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(part_path)
        .map_err(|error| {
            archive_io_error(
                format!(
                    "Could not create the archive part file {}: {error}",
                    part_path.display()
                ),
                part_path,
            )
        })?;
    write_archive(file, sources, part_path, cancel)?;
    verify_file(part_path, &expected, cancel)
}

fn write_archive(
    file: File,
    sources: &[ArchiveSource<'_>],
    part_path: &Path,
    cancel: &dyn Fn() -> bool,
) -> Result<(), ArchiveError> {
    let mut writer = ZipWriter::new(file);
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Stored)
        .large_file(true);
    let mut buffer = vec![0u8; WRITE_CHUNK_SIZE];
    for source in sources {
        if cancel() {
            return Err(ArchiveError::Cancelled);
        }
        match source {
            ArchiveSource::Slide {
                path,
                index,
                filename,
                byte_count,
                crc32,
            } => {
                writer.start_file(*filename, options).map_err(|error| {
                    archive_io_error(
                        format!(
                            "Could not start Slide {index} in the archive {}: {error}",
                            part_path.display()
                        ),
                        part_path,
                    )
                })?;
                let mut input = File::open(path).map_err(|error| {
                    slide_mismatch(
                        *index,
                        filename,
                        format!("could not read the file: {error}"),
                    )
                })?;
                let mut hasher = crc32fast::Hasher::new();
                let mut read_total = 0u64;
                loop {
                    if cancel() {
                        return Err(ArchiveError::Cancelled);
                    }
                    let read = match input.read(&mut buffer) {
                        Ok(0) => break,
                        Ok(read) => read,
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                        Err(error) => {
                            return Err(slide_mismatch(
                                *index,
                                filename,
                                format!("could not read the file: {error}"),
                            ));
                        }
                    };
                    hasher.update(&buffer[..read]);
                    read_total += read as u64;
                    writer.write_all(&buffer[..read]).map_err(|error| {
                        archive_io_error(
                            format!(
                                "Could not write Slide {index} to the archive {}: {error}",
                                part_path.display()
                            ),
                            part_path,
                        )
                    })?;
                }
                let actual_crc = hasher.finalize();
                if read_total != *byte_count {
                    return Err(slide_mismatch(
                        *index,
                        filename,
                        format!("recorded size {byte_count} bytes, actual size {read_total} bytes"),
                    ));
                }
                if actual_crc != *crc32 {
                    return Err(slide_mismatch(
                        *index,
                        filename,
                        format!("recorded CRC-32 {crc32:08x}, actual CRC-32 {actual_crc:08x}"),
                    ));
                }
            }
            ArchiveSource::Bytes { name, bytes } => {
                writer.start_file(*name, options).map_err(|error| {
                    archive_io_error(
                        format!(
                            "Could not start the archive entry {name:?} in {}: {error}",
                            part_path.display()
                        ),
                        part_path,
                    )
                })?;
                for chunk in bytes.chunks(WRITE_CHUNK_SIZE) {
                    if cancel() {
                        return Err(ArchiveError::Cancelled);
                    }
                    writer.write_all(chunk).map_err(|error| {
                        archive_io_error(
                            format!(
                                "Could not write the archive entry {name:?} to {}: {error}",
                                part_path.display()
                            ),
                            part_path,
                        )
                    })?;
                }
            }
        }
    }
    if cancel() {
        return Err(ArchiveError::Cancelled);
    }
    let file = writer.finish().map_err(|error| {
        archive_io_error(
            format!(
                "Could not finish the archive {}: {error}",
                part_path.display()
            ),
            part_path,
        )
    })?;
    file.sync_all().map_err(|error| {
        archive_io_error(
            format!(
                "Could not sync the archive {}: {error}",
                part_path.display()
            ),
            part_path,
        )
    })?;
    Ok(())
}

fn slide_mismatch(index: u32, filename: &str, detail: String) -> ArchiveError {
    ArchiveError::SlideMismatch {
        index,
        filename: filename.to_string(),
        detail,
    }
}

/// 이미 닫힌 `.cbz` 파일을 다시 열어 모든 항목을 끝까지 읽고 기대한 이름·개수·
/// 크기·`CRC-32`와 비교한다.
///
/// `zip` 크레이트의 `Stored` 읽기 경로는 항목 끝에서 기록된 `CRC-32`를 확인하고
/// 다르면 실패한다. 이 함수는 그 검증을 마지막까지 읽는 것으로 실행하고, 읽은
/// 바이트 수와 직접 계산한 `CRC-32`도 기록된 기대값과 다시 비교한다.
pub(crate) fn verify_file(
    path: &Path,
    expected: &[ArchiveEntry],
    cancel: &dyn Fn() -> bool,
) -> Result<(), ArchiveError> {
    if cancel() {
        return Err(ArchiveError::Cancelled);
    }
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(ArchiveError::Mismatch(format!(
                "the archive file is missing: {error}"
            )));
        }
        Err(error) => {
            return Err(archive_io_error(
                format!("Could not open the archive {}: {error}", path.display()),
                path,
            ));
        }
    };
    let mut archive = match ZipArchive::new(file) {
        Ok(archive) => archive,
        Err(error) => {
            return Err(zip_read_error(
                error,
                path,
                "The archive could not be opened",
            ))
        }
    };
    if archive.len() != expected.len() {
        return Err(ArchiveError::Mismatch(format!(
            "expected {} entries, found {}",
            expected.len(),
            archive.len()
        )));
    }
    let mut buffer = vec![0u8; WRITE_CHUNK_SIZE];
    for (position, wanted) in expected.iter().enumerate() {
        if cancel() {
            return Err(ArchiveError::Cancelled);
        }
        let mut entry = archive.by_index(position).map_err(|error| {
            zip_read_error(
                error,
                path,
                &format!(
                    "The archive entry at position {} could not be opened",
                    position + 1
                ),
            )
        })?;
        let name = match entry.name() {
            Ok(name) => name.into_owned(),
            Err(error) => {
                return Err(ArchiveError::Mismatch(format!(
                    "the archive entry at position {} has an invalid name: {error}",
                    position + 1
                )));
            }
        };
        if name != wanted.name {
            return Err(ArchiveError::Mismatch(format!(
                "expected entry {} to be named {:?}, found {:?}",
                position + 1,
                wanted.name,
                name
            )));
        }
        if entry.compression() != CompressionMethod::Stored {
            return Err(ArchiveError::Mismatch(format!(
                "the archive entry {:?} is not Stored ({:?})",
                wanted.name,
                entry.compression()
            )));
        }
        if entry.size() != wanted.byte_count {
            return Err(ArchiveError::Mismatch(format!(
                "the archive entry {:?} has size {}, expected {}",
                wanted.name,
                entry.size(),
                wanted.byte_count
            )));
        }
        if entry.crc32() != wanted.crc32 {
            return Err(ArchiveError::Mismatch(format!(
                "the archive entry {:?} records CRC-32 {:08x}, expected {:08x}",
                wanted.name,
                entry.crc32(),
                wanted.crc32
            )));
        }
        let mut hasher = crc32fast::Hasher::new();
        let mut total = 0u64;
        loop {
            if cancel() {
                return Err(ArchiveError::Cancelled);
            }
            match entry.read(&mut buffer) {
                Ok(0) => break,
                Ok(read) => {
                    hasher.update(&buffer[..read]);
                    total += read as u64;
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => {
                    return Err(zip_read_error(
                        ZipError::Io(error),
                        path,
                        &format!("The archive entry {:?} could not be read", wanted.name),
                    ));
                }
            }
        }
        if total != wanted.byte_count {
            return Err(ArchiveError::Mismatch(format!(
                "the archive entry {:?} yielded {total} bytes, expected {}",
                wanted.name, wanted.byte_count
            )));
        }
        let actual_crc = hasher.finalize();
        if actual_crc != wanted.crc32 {
            return Err(ArchiveError::Mismatch(format!(
                "the archive entry {:?} has CRC-32 {actual_crc:08x}, expected {:08x}",
                wanted.name, wanted.crc32
            )));
        }
    }
    Ok(())
}

/// 기존 `.cbz`가 이 작업의 기대 내용과 정확히 같은지 본다.
///
/// 없는 파일, 읽을 수 없는 압축 형식, 내용·이름·개수·크기·`CRC-32` 불일치는
/// [`ArchiveMatch::Differs`]다. `cancel`이 참을 돌려주면 읽기를 청크 사이에서
/// 멈추고 [`ArchiveMatch::Cancelled`]를 돌려준다. 그 밖의 읽기 오류는
/// `io_error`로 전파한다.
pub(crate) fn matches(
    path: &Path,
    expected: &[ArchiveEntry],
    cancel: &dyn Fn() -> bool,
) -> Result<ArchiveMatch, EngineError> {
    if cancel() {
        return Ok(ArchiveMatch::Cancelled);
    }
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_file() => {
            return Ok(ArchiveMatch::Differs);
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(ArchiveMatch::Differs),
        Err(error) => {
            return Err(EngineError::new(
                ErrorCode::IoError,
                format!(
                    "Could not inspect the existing archive {}: {error}",
                    path.display()
                ),
            )
            .with_path(path.to_string_lossy()));
        }
    }
    match verify_file(path, expected, cancel) {
        Ok(()) => Ok(ArchiveMatch::Matches),
        Err(ArchiveError::Cancelled) => Ok(ArchiveMatch::Cancelled),
        Err(ArchiveError::Mismatch(_)) | Err(ArchiveError::SlideMismatch { .. }) => {
            Ok(ArchiveMatch::Differs)
        }
        Err(ArchiveError::Io(error)) => Err(error),
    }
}

/// 기존 `.cbz`와 기대 내용을 비교한 결과.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ArchiveMatch {
    Matches,
    Differs,
    /// 취소 확인이 참을 돌려줘 끝까지 읽지 않고 멈췄다.
    Cancelled,
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    fn matches_without_cancel(path: &Path, expected: &[ArchiveEntry]) -> bool {
        matches(path, expected, &|| false).expect("match check") == ArchiveMatch::Matches
    }

    fn local_header(bytes: &[u8]) -> (u16, &[u8]) {
        assert_eq!(&bytes[..4], b"PK\x03\x04", "local file header signature");
        let method = u16::from_le_bytes([bytes[8], bytes[9]]);
        let name_len = u16::from_le_bytes([bytes[26], bytes[27]]) as usize;
        let extra_len = u16::from_le_bytes([bytes[28], bytes[29]]) as usize;
        let extra = &bytes[30 + name_len..30 + name_len + extra_len];
        (method, extra)
    }

    fn extra_has_zip64(extra: &[u8]) -> bool {
        let mut offset = 0usize;
        while offset + 4 <= extra.len() {
            let id = u16::from_le_bytes([extra[offset], extra[offset + 1]]);
            let length = u16::from_le_bytes([extra[offset + 2], extra[offset + 3]]) as usize;
            if id == 0x0001 {
                return true;
            }
            offset += 4 + length;
        }
        false
    }

    #[test]
    fn builds_stored_zip64_entries_that_an_independent_zip_reader_can_open() {
        let temp = tempfile::tempdir().expect("temp dir");
        let part = temp.path().join("archive.cbz.part");
        let first = b"first slide bytes";
        let second = b"second slide bytes, a little longer";
        let sources = [
            ArchiveSource::Bytes {
                name: "001.webp",
                bytes: first,
            },
            ArchiveSource::Bytes {
                name: "002.png",
                bytes: second,
            },
        ];
        build_and_verify(&part, &sources, &|| false).expect("build and verify");

        let raw = fs::read(&part).expect("read archive");
        let (method, extra) = local_header(&raw);
        assert_eq!(
            method, 0,
            "the first local header must store the entry uncompressed"
        );
        assert!(
            extra_has_zip64(extra),
            "large_file(true) must write a ZIP64 extra field even for a small entry"
        );
        assert_eq!(
            &raw[..4],
            b"PK\x03\x04",
            "the archive must start with a local file header"
        );

        let mut archive = ZipArchive::new(File::open(&part).expect("open archive"))
            .expect("zip reader parses archive");
        assert_eq!(archive.len(), 2);
        for (position, (name, expected)) in [("001.webp", &first[..]), ("002.png", &second[..])]
            .into_iter()
            .enumerate()
        {
            let mut entry = archive.by_index(position).expect("entry by position");
            assert_eq!(entry.name().expect("name"), name);
            assert_eq!(entry.compression(), CompressionMethod::Stored);
            assert_eq!(entry.size(), expected.len() as u64);
            assert_eq!(entry.crc32(), crc32fast::hash(expected));
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).expect("read entry");
            assert_eq!(bytes, expected);
        }

        let expected = [
            ArchiveEntry::from_bytes("001.webp", first),
            ArchiveEntry::from_bytes("002.png", second),
        ];
        assert!(matches_without_cancel(&part, &expected));
        let mut wrong_crc = expected.clone();
        wrong_crc[1].crc32 ^= 1;
        assert!(!matches_without_cancel(&part, &wrong_crc));
        let mut wrong_size = expected.clone();
        wrong_size[0].byte_count += 1;
        assert!(!matches_without_cancel(&part, &wrong_size));
        let mut wrong_name = expected.clone();
        wrong_name[0].name = "renamed.webp".to_string();
        assert!(!matches_without_cancel(&part, &wrong_name));
        let mut extra_entry = expected.to_vec();
        extra_entry.push(ArchiveEntry::from_bytes("extra.txt", b"extra"));
        assert!(!matches_without_cancel(&part, &extra_entry));
        assert!(!matches_without_cancel(&part, &expected[..1]));
    }

    #[test]
    fn verification_rejects_a_flipped_byte_and_ignores_a_missing_file_when_matching() {
        let temp = tempfile::tempdir().expect("temp dir");
        let part = temp.path().join("archive.cbz.part");
        let bytes = b"slide bytes used for corrupting";
        let sources = [ArchiveSource::Bytes {
            name: "001.webp",
            bytes,
        }];
        build_and_verify(&part, &sources, &|| false).expect("build and verify");
        let expected = [ArchiveEntry::from_bytes("001.webp", bytes)];

        let mut raw = fs::read(&part).expect("read archive");
        let header_name_len = u16::from_le_bytes([raw[26], raw[27]]) as usize;
        let header_extra_len = u16::from_le_bytes([raw[28], raw[29]]) as usize;
        let data_offset = 30 + header_name_len + header_extra_len;
        raw[data_offset] ^= 0xff;
        fs::write(&part, &raw).expect("write corrupted archive");
        let error = verify_file(&part, &expected, &|| false).expect_err("corruption is rejected");
        assert!(
            matches!(error, ArchiveError::Mismatch(_)),
            "a flipped data byte must be a mismatch: {error:?}"
        );
        assert!(!matches_without_cancel(&part, &expected));
        assert!(
            !matches_without_cancel(&temp.path().join("absent.cbz"), &expected),
            "a missing archive must not be treated as this job's output"
        );

        let mut truncated = fs::read(&part).expect("read archive");
        truncated.truncate(raw.len() / 2);
        fs::write(&part, &truncated).expect("write truncated archive");
        let error = verify_file(&part, &expected, &|| false).expect_err("truncation is rejected");
        assert!(
            matches!(error, ArchiveError::Mismatch(_)),
            "a truncated archive must be a mismatch: {error:?}"
        );
    }

    #[test]
    fn a_source_slide_that_differs_from_its_record_is_reported_as_a_slide_mismatch() {
        let temp = tempfile::tempdir().expect("temp dir");
        let slide = temp.path().join("001.webp");
        fs::write(&slide, b"actual slide bytes").expect("write slide");
        let part = temp.path().join("archive.cbz.part");
        let sources = [ArchiveSource::Slide {
            path: &slide,
            index: 1,
            filename: "001.webp",
            byte_count: b"actual slide bytes".len() as u64,
            crc32: crc32fast::hash(b"something else entirely"),
        }];
        let error = build_and_verify(&part, &sources, &|| false).expect_err("mismatch");
        match error {
            ArchiveError::SlideMismatch {
                index,
                filename,
                detail,
            } => {
                assert_eq!(index, 1);
                assert_eq!(filename, "001.webp");
                assert!(detail.contains("CRC-32"), "{detail}");
                assert!(
                    !detail
                        .chars()
                        .any(|character| ('가'..='힣').contains(&character)),
                    "mismatch detail must be English: {detail}"
                );
            }
            other => panic!("expected a Slide mismatch, got {other:?}"),
        }
    }

    #[test]
    fn build_and_verify_stops_promptly_when_cancelled() {
        let temp = tempfile::tempdir().expect("temp dir");
        let part = temp.path().join("archive.cbz.part");
        let bytes = vec![7u8; WRITE_CHUNK_SIZE * 4];
        let sources = [ArchiveSource::Bytes {
            name: "001.webp",
            bytes: &bytes,
        }];
        let calls = AtomicUsize::new(0);
        let error = build_and_verify(&part, &sources, &|| {
            calls.fetch_add(1, Ordering::SeqCst);
            calls.load(Ordering::SeqCst) > 2
        })
        .expect_err("cancelled");
        assert!(matches!(error, ArchiveError::Cancelled), "{error:?}");
        assert!(
            calls.load(Ordering::SeqCst) < 10,
            "cancellation must be observed between chunks, not after the whole entry"
        );
    }

    #[test]
    fn matching_a_large_archive_stops_promptly_when_cancelled() {
        let temp = tempfile::tempdir().expect("temp dir");
        let part = temp.path().join("archive.cbz");
        let bytes = vec![7u8; WRITE_CHUNK_SIZE * 4];
        let sources = [ArchiveSource::Bytes {
            name: "001.webp",
            bytes: &bytes,
        }];
        build_and_verify(&part, &sources, &|| false).expect("build archive");
        let expected = [ArchiveEntry::from_bytes("001.webp", &bytes)];
        let calls = AtomicUsize::new(0);
        let outcome = matches(&part, &expected, &|| {
            calls.fetch_add(1, Ordering::SeqCst);
            calls.load(Ordering::SeqCst) > 2
        })
        .expect("cancelled match is not an error");
        assert_eq!(
            outcome,
            ArchiveMatch::Cancelled,
            "cancellation must not be reported as a content difference"
        );
        assert!(
            calls.load(Ordering::SeqCst) < 10,
            "cancellation must be observed between chunks, not after the whole entry"
        );
        assert!(
            matches(&part, &expected, &|| true).expect("cancelled before reading")
                == ArchiveMatch::Cancelled
        );
    }

    /// 65,535개를 넘는 항목은 ZIP64 종료 레코드를 써야 읽을 수 있다. 작은 항목
    /// 65,536개로 그 경로를 확인하고, 각 항목의 로컬 헤더는 ZIP64 확장 필드를
    /// 가져 4GiB가 넘는 크기도 표현할 수 있어야 한다.
    #[test]
    fn builds_and_verifies_more_than_65535_entries_with_zip64_end_records() {
        const ENTRY_COUNT: usize = 65_536;
        let temp = tempfile::tempdir().expect("temp dir");
        let part = temp.path().join("many.cbz.part");
        let names = (0..ENTRY_COUNT)
            .map(|index| format!("entry-{index:05}.bin"))
            .collect::<Vec<_>>();
        let payload = b"x";
        let sources = names
            .iter()
            .map(|name| ArchiveSource::Bytes {
                name: name.as_str(),
                bytes: payload,
            })
            .collect::<Vec<_>>();
        build_and_verify(&part, &sources, &|| false).expect("build many entries");

        let raw = fs::read(&part).expect("read archive");
        assert!(
            raw.windows(4).any(|window| window == b"PK\x06\x06"),
            "more than 65535 entries must write a ZIP64 end of central directory record"
        );
        assert!(
            raw.windows(4).any(|window| window == b"PK\x06\x07"),
            "ZIP64 locator must follow the ZIP64 end record"
        );
        let archive = ZipArchive::new(File::open(&part).expect("open archive"))
            .expect("zip reader parses ZIP64 archive");
        assert_eq!(archive.len(), ENTRY_COUNT);
        let expected = names
            .iter()
            .map(|name| ArchiveEntry {
                name: name.clone(),
                byte_count: payload.len() as u64,
                crc32: crc32fast::hash(payload),
            })
            .collect::<Vec<_>>();
        verify_file(&part, &expected, &|| false).expect("all entries verify in order");
    }
}
