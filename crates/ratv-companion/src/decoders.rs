//! Decoders for Companion Link `NSKeyedArchiver` and OPACK response payloads
//! (`TVRCNowPlayingInfo`, `TVRCSiriRemoteInfo`, Up Next queues, and app lists).

use ratv_opack::OpackValue;

use crate::rti::KeyedArchive;
use crate::types::{AppInfo, CompanionNowPlaying, SiriRemoteInfo, UpNextItem, UpNextPage};
use crate::{Error, Result};

/// Parse `FetchLaunchableApplicationsEvent` content, supporting both modern
/// rich metadata dictionaries (`IncludeAppMetadataKey = true`) and legacy
/// `{bundleId: name}` maps.
pub(crate) fn parse_app_list(content: Option<&OpackValue>) -> Vec<AppInfo> {
    let Some(entries) = content.and_then(OpackValue::as_dict) else {
        return Vec::new();
    };
    let mut apps = Vec::with_capacity(entries.len());
    for (k, v) in entries {
        let Some(bundle_id) = k.as_str() else {
            continue;
        };
        if let Some(name) = v.as_str() {
            apps.push(AppInfo {
                bundle_id: bundle_id.to_string(),
                name: name.to_string(),
                icon_data: None,
                app_type: None,
                app_genre: None,
            });
        } else if v.as_dict().is_some() {
            let name = v
                .get("LocalizedAppName")
                .and_then(OpackValue::as_str)
                .unwrap_or(bundle_id)
                .to_string();
            let icon_data = v
                .get("ImageKey")
                .and_then(OpackValue::as_bytes)
                .filter(|b| !b.is_empty())
                .map(<[u8]>::to_vec);
            let app_type = v.get("ApplicationTypeKey").and_then(OpackValue::as_u64);
            let app_genre = v.get("ApplicationGenreKey").and_then(OpackValue::as_u64);
            apps.push(AppInfo {
                bundle_id: bundle_id.to_string(),
                name,
                icon_data,
                app_type,
                app_genre,
            });
        }
    }
    apps.sort_by_key(|a| a.name.to_lowercase());
    apps
}

fn extract_image_template_from_opack(dict: &OpackValue) -> Option<String> {
    let images = dict.get("images")?.as_dict()?;
    // Prefer 16:9 / coverArt / shelf artwork if available, otherwise take the first entry with `url`.
    let preferred = [
        "shelfImage",
        "coverArt16X9",
        "coverArt",
        "previewFrame",
        "keyframe",
    ];
    for key in preferred {
        if let Some(url) = dict
            .get("images")
            .and_then(|imgs| imgs.get(key))
            .and_then(|entry| entry.get("url"))
            .and_then(OpackValue::as_str)
            .filter(|s| !s.is_empty())
        {
            return Some(url.to_string());
        }
    }
    for (_, val) in images {
        if let Some(url) = val
            .get("url")
            .and_then(OpackValue::as_str)
            .filter(|s| !s.is_empty())
        {
            return Some(url.to_string());
        }
    }
    None
}

fn parse_up_next_item_opack(entry: &OpackValue) -> Option<UpNextItem> {
    let content = entry.get("content").unwrap_or(entry);
    let identifier = content.get("id").and_then(OpackValue::as_str)?.to_string();
    let title = content
        .get("title")
        .and_then(OpackValue::as_str)
        .unwrap_or(&identifier)
        .to_string();
    let kind = content
        .get("type")
        .and_then(OpackValue::as_str)
        .unwrap_or_default()
        .to_string();
    let genre = content
        .get("genres")
        .and_then(OpackValue::as_array)
        .and_then(|arr| arr.first())
        .and_then(|g| g.get("name"))
        .and_then(OpackValue::as_str)
        .map(str::to_string);
    let rating_description = content
        .get("rating")
        .and_then(|r| r.get("displayName"))
        .and_then(OpackValue::as_str)
        .map(str::to_string);
    let is_apple_original = entry
        .get("isAppleOriginal")
        .or_else(|| content.get("isAppleOriginal"))
        .and_then(|v| v.as_bool().or_else(|| v.as_u64().map(|n| n != 0)))
        .unwrap_or(false);

    Some(UpNextItem {
        identifier,
        title,
        show_title: content
            .get("showTitle")
            .and_then(OpackValue::as_str)
            .map(str::to_string),
        kind,
        genre,
        season_number: content.get("seasonNumber").and_then(OpackValue::as_u64),
        episode_number: content.get("episodeNumber").and_then(OpackValue::as_u64),
        duration: content.get("duration").and_then(OpackValue::as_f64),
        rating_description,
        description: content
            .get("description")
            .and_then(OpackValue::as_str)
            .map(str::to_string),
        reason: entry
            .get("localizedContext")
            .and_then(OpackValue::as_str)
            .map(str::to_string),
        service: entry
            .get("serviceName")
            .and_then(OpackValue::as_str)
            .map(str::to_string),
        is_apple_original,
        image_url_template: extract_image_template_from_opack(content),
        product_url: content
            .get("url")
            .and_then(OpackValue::as_str)
            .map(str::to_string),
        show_url: content
            .get("showUrl")
            .and_then(OpackValue::as_str)
            .map(str::to_string),
        show_identifier: content
            .get("showId")
            .and_then(OpackValue::as_str)
            .map(str::to_string),
        timestamp: entry.get("timestamp").and_then(OpackValue::as_f64),
    })
}

/// Parse `FetchUpNextInfoEvent` content (OPACK array or `NSKeyedArchiver` binary plist).
pub(crate) fn parse_up_next_page(content: Option<&OpackValue>) -> UpNextPage {
    let Some(c) = content else {
        return UpNextPage::default();
    };
    let pagination_token = c
        .get("PaginationTokenKey")
        .and_then(OpackValue::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let mut items = Vec::new();
    if let Some(raw_items) = c.get("UpNextInfosKey").and_then(OpackValue::as_array) {
        for entry in raw_items {
            if let Some(item) = parse_up_next_item_opack(entry) {
                items.push(item);
            }
        }
    } else if let Some(raw_bytes) = c.get("UpNextInfosKey").and_then(OpackValue::as_bytes)
        && let Ok(archive) = KeyedArchive::from_bytes(raw_bytes)
        && let Some(root) = archive.top("root")
    {
        // Support `NSKeyedArchiver`-encoded `NSArray<TVRCUpNextInfo>` if tvOS encodes it as binary plist.
        let archived_objs = root
            .as_dictionary()
            .and_then(|d| d.get("NS.objects"))
            .and_then(|v| archive.resolve(v))
            .and_then(plist::Value::as_array);
        if let Some(arr) = archived_objs {
            for entry in arr {
                let Some(up_next) = archive.resolve(entry) else {
                    continue;
                };
                let media = archive.get(up_next, "mediaInfo").unwrap_or(up_next);
                let Some(identifier) = archive
                    .get(media, "identifier")
                    .and_then(|v| archive.as_string(v))
                else {
                    continue;
                };
                let title = archive
                    .get(media, "title")
                    .and_then(|v| archive.as_string(v))
                    .unwrap_or_else(|| identifier.clone());
                let kind_code = archive
                    .get(media, "kind")
                    .and_then(|v| archive.as_u64(v))
                    .unwrap_or(0);
                let kind = match kind_code {
                    1 => "Episode",
                    2 => "Movie",
                    3 => "Show",
                    4 => "SportingEvent",
                    _ => "",
                }
                .to_string();
                items.push(UpNextItem {
                    identifier,
                    title,
                    show_title: archive
                        .get(media, "showTitle")
                        .and_then(|v| archive.as_string(v)),
                    kind,
                    genre: archive
                        .get(media, "genre")
                        .and_then(|v| archive.as_string(v)),
                    season_number: archive
                        .get(media, "seasonNumber")
                        .and_then(|v| archive.as_u64(v)),
                    episode_number: archive
                        .get(media, "episodeNumber")
                        .and_then(|v| archive.as_u64(v)),
                    duration: archive
                        .get(media, "duration")
                        .and_then(|v| archive.as_f64(v)),
                    rating_description: archive
                        .get(media, "ratingDescription")
                        .and_then(|v| archive.as_string(v)),
                    description: archive
                        .get(media, "extendedDescription")
                        .and_then(|v| archive.as_string(v)),
                    reason: archive
                        .get(up_next, "reason")
                        .and_then(|v| archive.as_string(v)),
                    service: archive
                        .get(up_next, "service")
                        .and_then(|v| archive.as_string(v)),
                    is_apple_original: archive
                        .get(up_next, "isAppleOriginal")
                        .or_else(|| archive.get(media, "isAppleOriginal"))
                        .and_then(|v| archive.as_bool(v))
                        .unwrap_or(false),
                    image_url_template: archive
                        .get(media, "imageURLTemplate")
                        .and_then(|v| archive.as_string(v)),
                    product_url: archive
                        .get(media, "productURL")
                        .and_then(|v| archive.as_string(v)),
                    show_url: archive
                        .get(media, "showURL")
                        .and_then(|v| archive.as_string(v)),
                    show_identifier: archive
                        .get(media, "showIdentifier")
                        .and_then(|v| archive.as_string(v)),
                    timestamp: archive
                        .get(up_next, "timestamp")
                        .and_then(|v| archive.as_f64(v)),
                });
            }
        }
    }

    UpNextPage {
        items,
        pagination_token,
    }
}

/// Decode a `TVRCNowPlayingInfo` `NSKeyedArchiver` binary plist payload from
/// Companion `NowPlayingInfo` / `FetchCurrentNowPlayingInfoEvent`.
pub fn decode_companion_now_playing(bytes: &[u8]) -> Result<CompanionNowPlaying> {
    let archive = KeyedArchive::from_bytes(bytes)?;
    let root = archive
        .top("root")
        .ok_or_else(|| Error::Protocol("TVRCNowPlayingInfo archive missing `$top.root`".into()))?;

    let metadata = archive.get(root, "metadata");
    Ok(CompanionNowPlaying {
        identifier: archive
            .get(root, "identifier")
            .and_then(|v| archive.as_string(v)),
        playback_rate: archive
            .get(root, "playbackRate")
            .and_then(|v| archive.as_f64(v)),
        playback_state: archive
            .get(root, "playbackState")
            .and_then(|v| archive.as_i64(v)),
        player_identifier: archive
            .get(root, "playerIdentifier")
            .and_then(|v| archive.as_string(v)),
        captions_enabled: archive
            .get(root, "captionsEnabled")
            .and_then(|v| archive.as_bool(v)),
        has_valid_caption_options: archive
            .get(root, "hasValidCaptionOptions")
            .and_then(|v| archive.as_bool(v)),
        image_data: archive
            .get(root, "imageData")
            .and_then(|v| archive.as_bytes(v))
            .filter(|b| !b.is_empty()),
        image_data_is_placeholder: archive
            .get(root, "imageDataIsPlaceholder")
            .and_then(|v| archive.as_bool(v))
            .unwrap_or(false),
        title: metadata
            .and_then(|m| archive.get(m, "title"))
            .and_then(|v| archive.as_string(v)),
        episode_title: metadata
            .and_then(|m| archive.get(m, "episodeTitle"))
            .and_then(|v| archive.as_string(v)),
        genre: metadata
            .and_then(|m| archive.get(m, "genre"))
            .and_then(|v| archive.as_string(v)),
        duration: metadata
            .and_then(|m| archive.get(m, "duration"))
            .and_then(|v| archive.as_f64(v)),
        season_number: metadata
            .and_then(|m| archive.get(m, "seasonNumber"))
            .and_then(|v| archive.as_u64(v)),
        episode_number: metadata
            .and_then(|m| archive.get(m, "episodeNumber"))
            .and_then(|v| archive.as_u64(v)),
        rating_description: metadata
            .and_then(|m| archive.get(m, "ratingDescription"))
            .and_then(|v| archive.as_string(v)),
        extended_description: metadata
            .and_then(|m| archive.get(m, "extendedDescription"))
            .and_then(|v| archive.as_string(v)),
        bundle_id: metadata
            .and_then(|m| archive.get(m, "bundleID"))
            .and_then(|v| archive.as_string(v)),
        canonical_id: metadata
            .and_then(|m| archive.get(m, "canonicalID"))
            .and_then(|v| archive.as_string(v)),
        is_apple_original: metadata
            .and_then(|m| archive.get(m, "isAppleOriginal"))
            .and_then(|v| archive.as_bool(v))
            .unwrap_or(false),
        image_url_template: metadata
            .and_then(|m| archive.get(m, "imageURLTemplate"))
            .and_then(|v| archive.as_string(v)),
    })
}

/// Decode a `TVRCSiriRemoteInfo` `NSKeyedArchiver` binary plist payload from
/// Companion `FetchSiriRemoteInfo` / `PushSiriRemoteInfo`.
pub fn decode_siri_remote_info(bytes: &[u8]) -> Result<SiriRemoteInfo> {
    let archive = KeyedArchive::from_bytes(bytes)?;
    let root = archive
        .top("root")
        .ok_or_else(|| Error::Protocol("TVRCSiriRemoteInfo archive missing `$top.root`".into()))?;

    Ok(SiriRemoteInfo {
        name: archive.get(root, "name").and_then(|v| archive.as_string(v)),
        tv_name: archive
            .get(root, "tvName")
            .and_then(|v| archive.as_string(v)),
        tv_model: archive
            .get(root, "tvModel")
            .and_then(|v| archive.as_string(v)),
        identifier: archive
            .get(root, "identifier")
            .and_then(|v| archive.as_string(v)),
        serial_number: archive
            .get(root, "serialNumber")
            .and_then(|v| archive.as_string(v)),
        firmware_version: archive
            .get(root, "firmwareVersion")
            .and_then(|v| archive.as_string(v)),
        supports_find_my: archive
            .get(root, "supportsFindMy")
            .and_then(|v| archive.as_bool(v))
            .unwrap_or(false),
        connected: archive
            .get(root, "connected")
            .and_then(|v| archive.as_bool(v))
            .unwrap_or(false),
        bt_address: archive
            .get(root, "btAddressData")
            .and_then(|v| archive.as_bytes(v))
            .filter(|b| !b.is_empty()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_test_keyed_archive(objects: Vec<plist::Value>) -> Vec<u8> {
        let mut top = plist::Dictionary::new();
        top.insert("root".into(), plist::Value::Uid(plist::Uid::new(1)));
        let mut root = plist::Dictionary::new();
        root.insert(
            "$archiver".into(),
            plist::Value::String("NSKeyedArchiver".into()),
        );
        root.insert("$version".into(), plist::Value::Integer(100_000.into()));
        root.insert("$top".into(), plist::Value::Dictionary(top));
        root.insert("$objects".into(), plist::Value::Array(objects));
        let mut out = Vec::new();
        plist::to_writer_binary(&mut out, &plist::Value::Dictionary(root)).unwrap();
        out
    }

    #[test]
    fn parse_app_list_handles_rich_metadata_and_legacy_maps() {
        let rich = OpackValue::dict([
            (
                "com.netflix.Netflix",
                OpackValue::dict([
                    ("LocalizedAppName", OpackValue::from("Netflix")),
                    ("ImageKey", OpackValue::Bytes(vec![0x89, 0x50, 0x4E, 0x47])),
                    ("ApplicationTypeKey", OpackValue::from(1u64)),
                    ("ApplicationGenreKey", OpackValue::from(6016u64)),
                ]),
            ),
            ("com.apple.TVSettings", OpackValue::from("Settings")),
        ]);
        let apps = parse_app_list(Some(&rich));
        assert_eq!(apps.len(), 2);
        assert_eq!(apps[0].bundle_id, "com.netflix.Netflix");
        assert_eq!(apps[0].name, "Netflix");
        assert_eq!(
            apps[0].icon_data.as_deref(),
            Some(&[0x89, 0x50, 0x4E, 0x47][..])
        );
        assert_eq!(apps[0].app_type, Some(1));
        assert_eq!(apps[0].app_genre, Some(6016));
        assert_eq!(apps[1].bundle_id, "com.apple.TVSettings");
        assert_eq!(apps[1].name, "Settings");
        assert!(apps[1].icon_data.is_none());
    }

    #[test]
    fn decode_companion_now_playing_and_siri_remote_info_archives() {
        let mut meta = plist::Dictionary::new();
        meta.insert("title".into(), plist::Value::Uid(plist::Uid::new(3)));
        meta.insert("episodeTitle".into(), plist::Value::Uid(plist::Uid::new(4)));
        meta.insert("duration".into(), plist::Value::Real(3600.0));
        meta.insert("seasonNumber".into(), plist::Value::Integer(2.into()));
        meta.insert("episodeNumber".into(), plist::Value::Integer(5.into()));
        meta.insert("isAppleOriginal".into(), plist::Value::Boolean(true));

        let mut np_root = plist::Dictionary::new();
        np_root.insert("playbackRate".into(), plist::Value::Real(1.0));
        np_root.insert("playbackState".into(), plist::Value::Integer(1.into()));
        np_root.insert("captionsEnabled".into(), plist::Value::Boolean(true));
        np_root.insert("hasValidCaptionOptions".into(), plist::Value::Boolean(true));
        np_root.insert("metadata".into(), plist::Value::Uid(plist::Uid::new(2)));

        let np_bytes = build_test_keyed_archive(vec![
            plist::Value::String("$null".into()),
            plist::Value::Dictionary(np_root),
            plist::Value::Dictionary(meta),
            plist::Value::String("Severance".into()),
            plist::Value::String("Trojan's Horse".into()),
        ]);
        let np = decode_companion_now_playing(&np_bytes).unwrap();
        assert_eq!(np.title.as_deref(), Some("Severance"));
        assert_eq!(np.episode_title.as_deref(), Some("Trojan's Horse"));
        assert_eq!(np.captions_enabled, Some(true));
        assert_eq!(np.has_valid_caption_options, Some(true));
        assert_eq!(np.season_number, Some(2));
        assert_eq!(np.episode_number, Some(5));
        assert!(np.is_apple_original);

        let mut remote_root = plist::Dictionary::new();
        remote_root.insert("name".into(), plist::Value::Uid(plist::Uid::new(2)));
        remote_root.insert(
            "firmwareVersion".into(),
            plist::Value::Uid(plist::Uid::new(3)),
        );
        remote_root.insert("supportsFindMy".into(), plist::Value::Boolean(true));
        remote_root.insert("connected".into(), plist::Value::Boolean(true));
        let remote_bytes = build_test_keyed_archive(vec![
            plist::Value::String("$null".into()),
            plist::Value::Dictionary(remote_root),
            plist::Value::String("Siri Remote".into()),
            plist::Value::String("0x0084".into()),
        ]);
        let info = decode_siri_remote_info(&remote_bytes).unwrap();
        assert_eq!(info.name.as_deref(), Some("Siri Remote"));
        assert_eq!(info.firmware_version.as_deref(), Some("0x0084"));
        assert!(info.supports_find_my);
        assert!(info.connected);
    }

    #[test]
    fn parse_up_next_page_from_opack() {
        let page_raw = OpackValue::dict([
            ("PaginationTokenKey", OpackValue::from("next-page-2")),
            (
                "UpNextInfosKey",
                OpackValue::Array(vec![OpackValue::dict([
                    ("localizedContext", OpackValue::from("Continue Watching")),
                    (
                        "content",
                        OpackValue::dict([
                            ("id", OpackValue::from("umc.cmc.42")),
                            ("title", OpackValue::from("Pilot")),
                            ("showTitle", OpackValue::from("Silo")),
                            ("type", OpackValue::from("Episode")),
                            ("seasonNumber", OpackValue::from(1u64)),
                            ("episodeNumber", OpackValue::from(1u64)),
                            (
                                "images",
                                OpackValue::dict([(
                                    "coverArt16X9",
                                    OpackValue::dict([(
                                        "url",
                                        OpackValue::from("https://example.com/{w}x{h}.{f}"),
                                    )]),
                                )]),
                            ),
                        ]),
                    ),
                ])]),
            ),
        ]);
        let page = parse_up_next_page(Some(&page_raw));
        assert_eq!(page.pagination_token.as_deref(), Some("next-page-2"));
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].identifier, "umc.cmc.42");
        assert_eq!(page.items[0].show_title.as_deref(), Some("Silo"));
        assert_eq!(page.items[0].play_kind_code(), 1);
        assert_eq!(
            page.items[0].image_url_template.as_deref(),
            Some("https://example.com/{w}x{h}.{f}")
        );
    }
}
