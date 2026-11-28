use std::process::ExitCode;

use hd24_rust::{OpenMode, Superblock, WordSwapSource, open_sector_source};

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let Some(path) = args.next() else {
        eprintln!("usage: describe_image <device|image>");
        return ExitCode::from(2);
    };

    match describe(&path) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}

fn describe(path: &std::ffi::OsStr) -> Result<(), hd24_rust::SectorError> {
    let source = open_sector_source(path, OpenMode::ReadOnly)?;
    println!(
        "{}: {} ({} sectors, {})",
        std::path::Path::new(path).display(),
        source.description(),
        source.sector_count(),
        if source.is_writable() {
            "writable"
        } else {
            "read-only"
        }
    );

    if source.sector_count() == 0 {
        return Ok(());
    }

    let mut fst = WordSwapSource::new(source);
    let superblock = Superblock::read(&mut fst)?;
    let version = String::from_utf8_lossy(&superblock.version);
    println!(
        "ADAT FST version {version:?}: {} sectors/audio block, {} blocks/cluster",
        superblock.audio_block_sectors, superblock.audio_blocks_per_cluster
    );

    let info = superblock.read_drive_info(&mut fst)?;
    let songs = superblock.read_song_usage(&mut fst)?;
    let drive = superblock.read_drive_usage(&mut fst)?;
    println!(
        "volume {:?}: {} projects, {} songs, {}/{} clusters used, checksum {}",
        info.volume_name(),
        info.project_count,
        songs.used_count(),
        drive.used_clusters(),
        drive.capacity(),
        if drive.checksum_valid() {
            "ok"
        } else {
            "INVALID"
        }
    );

    if let Ok(project) = superblock.read_project_info(&mut fst, info.last_project_sector) {
        println!(
            "last project {:?}: {} songs",
            project.name(),
            project.song_count
        );
        let first_song = project
            .active_song_sectors(superblock.max_songs_per_project)
            .next();
        if let Some(song_sector) = first_song
            && let Ok(song) = superblock.read_song_entry(&mut fst, song_sector)
        {
            println!(
                "first song {:?}: {} Hz, {}-bit, {} tracks, {} wamples{}",
                song.name(),
                song.sample_rate,
                song.bit_depth_value(),
                song.physical_channels,
                song.wamples,
                if song.is_write_protected() {
                    ", write protected"
                } else {
                    ""
                }
            );
            if let Ok(table) = superblock.read_file_allocation(&mut fst, song_sector) {
                println!(
                    "  {} allocation run(s), {} audio blocks",
                    table.len(),
                    table.total_audio_blocks()
                );
            }
        }
    }
    Ok(())
}
