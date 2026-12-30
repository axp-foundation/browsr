//! Media types that this browser plays.

/// `canPlayType` answer for `mime`: `"probably"`, `"maybe"`, or `""`.
#[must_use]
pub(crate) fn can_play_mime(mime: &str) -> &'static str {
    let mut parts = mime.split(';');
    let base = parts.next().unwrap_or("").trim().to_ascii_lowercase();
    // Codecs that the container holds, and the answer for the type alone.
    let (codecs, alone): (&[&str], _) = match base.as_str() {
        "video/mp4" | "video/x-m4v" => (
            &["avc1", "avc3", "vp09", "vp9", "mp4a", "opus", "flac", "mp3"],
            "maybe",
        ),
        "audio/mp4" | "audio/x-m4a" => (&["mp4a", "opus", "flac", "mp3"], "maybe"),
        "video/webm" => (&["vp09", "vp9", "opus", "vorbis"], "maybe"),
        "audio/webm" => (&["opus", "vorbis"], "maybe"),
        "audio/ogg" | "application/ogg" => (&["opus", "vorbis", "flac"], "maybe"),
        "audio/wav" | "audio/x-wav" => (&["1"], "maybe"),
        "audio/mpeg" | "audio/mp3" | "audio/x-mp3" => (&["mp3"], "probably"),
        "audio/aac" => (&["mp4a"], "probably"),
        "audio/flac" => (&["flac"], "probably"),
        _ => return "",
    };
    let list = parts.find_map(|part| {
        let (name, value) = part.split_once('=')?;
        name.trim()
            .eq_ignore_ascii_case("codecs")
            .then(|| value.trim().trim_matches(['"', '\'']).to_ascii_lowercase())
    });
    match list {
        None => alone,
        Some(list) if list.trim().is_empty() => alone,
        Some(list)
            if list
                .split(',')
                .all(|codec| codec_plays(codec.trim(), codecs)) =>
        {
            "probably"
        }
        Some(_) => "",
    }
}

/// `true` when a `SourceBuffer` takes data of type `mime`.
#[must_use]
pub(crate) fn can_append_mime(mime: &str) -> bool {
    let base = mime.split(';').next().unwrap_or("").trim();
    let known = ["video/mp4", "audio/mp4", "video/webm", "audio/webm"]
        .iter()
        .any(|known| base.eq_ignore_ascii_case(known));
    (known || is_bare_sound(mime)) && !can_play_mime(mime).is_empty()
}

/// `true` for streams of bare sound frames, which have no time stamps.
#[must_use]
pub(crate) fn is_bare_sound(mime: &str) -> bool {
    let base = mime.split(';').next().unwrap_or("").trim();
    base.eq_ignore_ascii_case("audio/mpeg") || base.eq_ignore_ascii_case("audio/aac")
}

/// `true` when `codec` is one of `allowed` with a profile that decodes.
fn codec_plays(codec: &str, allowed: &[&str]) -> bool {
    let mut fields = codec.split('.');
    let name = fields.next().unwrap_or("");
    let profile = fields.next();
    allowed.contains(&name)
        && match name {
            // Baseline, Main, and High: 8 bit, 4:2:0.
            "avc1" | "avc3" => matches!(
                profile.and_then(|field| field.get(..2)),
                Some("42" | "4d" | "64")
            ),
            "vp09" => profile == Some("00"),
            // MPEG-4 AAC, plain or with the HE extensions, MPEG-2 AAC, and MP3.
            "mp4a" => match profile {
                None => true,
                Some("40") => matches!(fields.next(), None | Some("2" | "02" | "5" | "05" | "29")),
                Some(object) => matches!(object, "66" | "67" | "68" | "69" | "6b"),
            },
            _ => true,
        }
}
