use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::{io::Cursor, io::Read, path::PathBuf};

use anyhow::{Context, Result};
use futures::{FutureExt, StreamExt};
use html5ever::{parse_document, tendril::TendrilSink};
use indicatif::ProgressStyle;
use jiff::{Zoned, civil::DateTime, tz::TimeZone};
use markup5ever_rcdom::{NodeData, RcDom};
use tap::Tap;
use tokio::fs::File;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tracing::{Instrument, Span, info_span};
use tracing_core::LevelFilter;
use tracing_indicatif::IndicatifLayer;
use tracing_indicatif::span_ext::IndicatifSpanExt;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use url::Url;
use zip::ZipArchive;

#[derive(Debug)]
struct Memory {
    mid: String,
    typ: String,
    datetime: Zoned,
    latitude: String,
    longitude: String,
    url: Url,
}

#[tokio::main]
async fn main() -> Result<()> {
    let indicatif_layer = IndicatifLayer::new();

    tracing_subscriber::registry()
        .with(LevelFilter::INFO)
        .with(tracing_subscriber::fmt::layer().with_writer(indicatif_layer.get_stderr_writer()))
        .with(indicatif_layer)
        .init();

    let main_span = info_span!("main");

    let Some(path) = std::env::args().nth(1).map(PathBuf::from) else {
        anyhow::bail!("need a path to snapchat memories folder");
    };

    let mut html_path = path.clone();
    html_path.push("html");
    html_path.push("memories_history.html");

    let memories_html = tokio::fs::read(&html_path)
        .await
        .with_context(|| format!("failed to read file at {html_path:?}"))?;

    let mut cursor = Cursor::new(memories_html);

    let dom = parse_document(RcDom::default(), Default::default())
        .from_utf8()
        .read_from(&mut cursor)
        .with_context(|| format!("pailed to parse {path:?} as html"))?;

    let table = dom
        .document
        .children
        .take()
        .into_iter()
        .find(|v| {
            if let NodeData::Element { name, .. } = &v.data
                && &*name.local == "html"
            {
                true
            } else {
                false
            }
        })
        .context("failed to find root")?
        .children
        .take()
        .into_iter()
        .find(|v| {
            if let NodeData::Element { name, .. } = &v.data
                && &*name.local == "body"
            {
                true
            } else {
                false
            }
        })
        .context("failed to find body")?
        .children
        .take()
        .into_iter()
        .find(|v| {
            if let NodeData::Element { name, attrs, .. } = &v.data
                && &*name.local == "div"
                && attrs
                    .borrow()
                    .iter()
                    .any(|v| &*v.name.local == "class" && &*v.value == "rightpanel")
            {
                true
            } else {
                false
            }
        })
        .context("failed to find rightpanel")?
        .children
        .take()
        .into_iter()
        .find(|v| {
            if let NodeData::Element { name, .. } = &v.data
                && &*name.local == "table"
            {
                true
            } else {
                false
            }
        })
        .context("failed to find table")?
        .children
        .take()
        .into_iter()
        .find(|v| {
            if let NodeData::Element { name, .. } = &v.data
                && &*name.local == "tbody"
            {
                true
            } else {
                false
            }
        })
        .context("failed to find tbody")?;

    let mut memories = Vec::new();

    for child in table.children.take() {
        if child.children.borrow().iter().any(|v| {
            if let NodeData::Element { name, .. } = &v.data
                && &*name.local == "th"
            {
                true
            } else {
                false
            }
        }) {
            continue;
        }

        let Ok(cols) = <[_; 4]>::try_from(child.children.take()) else {
            anyhow::bail!("invalid row");
        };

        let [Some(datetime), Some(typ), Some(location), Some(link)] =
            cols.map(|v| v.children.take().into_iter().next())
        else {
            continue;
        };

        let NodeData::Text { contents: datetime } = &datetime.data else {
            continue;
        };

        let Ok(Ok(datetime)) =
            DateTime::strptime("%Y-%m-%d %H:%M:%S UTC", datetime.borrow().as_bytes())
                .map(|v| v.to_zoned(TimeZone::UTC))
        else {
            continue;
        };

        let NodeData::Text { contents: typ } = &typ.data else {
            continue;
        };

        let typ = typ.take();

        let NodeData::Text { contents: location } = &location.data else {
            continue;
        };

        let location = location.take();

        let Some((_, coords)) = location.split_once(": ") else {
            continue;
        };

        let Some((latitude, longitude)) = coords.split_once(", ") else {
            continue;
        };

        let Some(link) = link.children.take().into_iter().next().and_then(|v| {
            if let NodeData::Element { name, attrs, .. } = &v.data
                && &*name.local == "a"
                && let Some(onclick) = attrs
                    .take()
                    .into_iter()
                    .find(|v| &*v.name.local == "onclick")
            {
                onclick
                    .value
                    .strip_prefix("downloadMemories('")
                    .and_then(|v| v.strip_suffix("', this, true); return false;"))
                    .map(|v| v.to_string())
            } else {
                None
            }
        }) else {
            continue;
        };

        let Ok(link) = Url::parse(&link) else {
            continue;
        };

        let Some((_, mid)) = link.query_pairs().find(|(fst, _)| fst == "mid") else {
            continue;
        };

        memories.push(Memory {
            mid: mid.to_string(),
            typ: typ.to_string(),
            datetime,
            latitude: latitude.to_string(),
            longitude: longitude.to_string(),
            url: link,
        });
    }

    memories.truncate(10);

    main_span.pb_set_style(&ProgressStyle::with_template("{wide_bar} {pos}/{len} {msg}").unwrap());
    main_span.pb_set_length(memories.len() as u64);

    let client = reqwest::Client::new();

    futures::stream::iter(memories)
        .map(|memory| {
            let client = client.clone();
            let mut filepath = path.clone();

            async move {
                filepath.push("downloads");
                filepath.push(format!("{}", memory.mid));

                let mut final_filepath = filepath.clone();
                final_filepath.pop();
                final_filepath.push(format!(
                    "snapchat-{}.{}",
                    memory.mid,
                    if memory.typ == "Image" { "jpg" } else { "mp4" }
                ));

                if !final_filepath.exists() {
                    let Ok(resp) = client
                        .get(memory.url.clone())
                        .send()
                        .instrument(info_span!("Downloading {}...", memory.mid))
                        .await
                        .inspect_err(|e| {
                            tracing::error!("failed to download {}: {:?}", memory.mid, e)
                        })
                    else {
                        return;
                    };

                    if let Err(e) = resp.error_for_status_ref() {
                        tracing::error!("failed to download {}: {:?}", memory.mid, e);
                        return;
                    }

                    let Some(downloaded_filetype_raw) = resp.headers().get("Content-Type") else {
                        tracing::error!("unknown Content-Type for {}", memory.mid);
                        return;
                    };

                    let Ok(downloaded_filetype) =
                        downloaded_filetype_raw.to_str().inspect_err(|e| {
                            tracing::error!("unknown Content-Type for {}: {:?}", memory.mid, e)
                        })
                    else {
                        return;
                    };

                    if downloaded_filetype == "application/zip" {
                        let Ok(full_body) = resp.bytes().await.inspect_err(|e| {
                            tracing::error!("failed to get bytes for {}: {:?}", memory.mid, e)
                        }) else {
                            return;
                        };
                        let cursor = Cursor::new(full_body);

                        let Ok(mut zip) = ZipArchive::new(cursor).inspect_err(|e| {
                            tracing::error!("failed to unzip for {}: {:?}", memory.mid, e)
                        }) else {
                            return;
                        };

                        if let Err(e) = tokio::fs::create_dir(&filepath).await {
                            tracing::error!("failed to create folder '{:?}': {:?}", filepath, e);
                            return;
                        }

                        for i in 0..zip.len() {
                            let mut zip_file = zip.by_index(i).unwrap();

                            let mut zip_filepath = filepath.clone();
                            zip_filepath.push(zip_file.name());

                            let Ok(mut file) = File::create(&zip_filepath).await.inspect_err(|e| {
                                tracing::error!("failed to create file {:?}: {:?}", zip_filepath, e)
                            }) else {
                                return;
                            };

                            let mut bytes = Vec::new();
                            if let Err(e) = zip_file.read_to_end(&mut bytes) {
                                tracing::error!("failed to get bytes for {}: {:?}", memory.mid, e);
                                return;
                            };

                            if let Err(e) = file.write_all(&mut bytes).await {
                                tracing::error!(
                                    "failed to write chunk for {}: {:?}",
                                    memory.mid,
                                    e
                                );
                                return;
                            }
                        }

                        let memory = &memory;
                        let filepath = &filepath;
                        let final_filepath = &final_filepath;
                        async move {
                            if memory.typ == "Image" {
                                let mut main_image = filepath.clone();
                                main_image.push(format!("{}-main.jpg", memory.mid));

                                let mut overlay_image = filepath.clone();
                                overlay_image.push(format!("{}-overlay.png", memory.mid));

                                let Ok(identify_output) = Command::new("identify")
                                    .arg("-format")
                                    .arg("%wx%h")
                                    .arg(&main_image)
                                    .output()
                                    .await
                                    .inspect_err(|e| {
                                        tracing::error!(
                                            "failed to spawn `identify` for {}: {:?}",
                                            memory.mid,
                                            e
                                        )
                                    })
                                else {
                                    return;
                                };

                                if !identify_output.status.success() {
                                    tracing::error!(
                                        "failed to run `identify` for {}: {}",
                                        memory.mid,
                                        String::from_utf8_lossy(&identify_output.stderr)
                                    );
                                    return;
                                }

                                let dimensions = String::from_utf8_lossy(&identify_output.stdout)
                                    .trim()
                                    .to_string();

                                let Ok(output) = Command::new("composite")
                                    .arg("-resize")
                                    .arg(dimensions)
                                    .arg("-gravity")
                                    .arg("NorthWest")
                                    .arg(overlay_image)
                                    .arg(main_image)
                                    .arg(final_filepath)
                                    .tap(|cmd| tracing::debug!("{:?}", cmd))
                                    .output()
                                    .await
                                    .inspect_err(|e| {
                                        tracing::error!(
                                            "failed to spawn `composite` for {}: {:?}",
                                            memory.mid,
                                            e
                                        )
                                    })
                                else {
                                    return;
                                };

                                if !output.status.success() {
                                    tracing::error!(
                                        "failed to run `composite` for {}: {} / {}",
                                        memory.mid,
                                        String::from_utf8_lossy(&output.stderr),
                                        String::from_utf8_lossy(&output.stdout),
                                    );
                                    return;
                                }
                            }

                            if memory.typ == "Video" {
                                let mut main_video = filepath.clone();
                                main_video.push(format!("{}-main.mp4", memory.mid));

                                let mut overlay_image = filepath.clone();
                                overlay_image.push(format!("{}-overlay.png", memory.mid));

                                let Ok(output) = Command::new("ffmpeg")
                                    .arg("-i")
                                    .arg(main_video)
                                    .arg("-i")
                                    .arg(overlay_image)
                                    .arg("-filter_complex")
                                    .arg("[1][0]scale2ref[2nd][ref];[ref][2nd] overlay=W-w:H-h")
                                    .arg("-c:a")
                                    .arg("copy")
                                    .arg(final_filepath)
                                    .tap(|cmd| tracing::debug!("{:?}", cmd))
                                    .output()
                                    .await
                                    .inspect_err(|e| {
                                        tracing::error!(
                                            "failed to spawn `ffmpeg` for {}: {:?}",
                                            memory.mid,
                                            e
                                        )
                                    })
                                else {
                                    return;
                                };

                                if !output.status.success() {
                                    tracing::error!(
                                        "failed to run `ffmpeg` for {}: {} / {}",
                                        memory.mid,
                                        String::from_utf8_lossy(&output.stderr),
                                        String::from_utf8_lossy(&output.stdout),
                                    );
                                    return;
                                }
                            }
                        }
                        .instrument(info_span!("Processing...", memory.typ, memory.mid))
                        .await
                    } else {
                        if !((downloaded_filetype == "video/mp4" && memory.typ == "Video")
                            || (downloaded_filetype == "image/jpg" && memory.typ == "Image"))
                        {
                            tracing::error!(
                                "mismatch filetype & memory type for {}: '{}' vs '{}'",
                                memory.mid,
                                downloaded_filetype,
                                memory.typ
                            );
                        }

                        let Ok(mut file) = File::create(&final_filepath).await.inspect_err(|e| {
                            tracing::error!("failed to open file {:?}: {:?}", final_filepath, e)
                        }) else {
                            return;
                        };

                        let memory = &memory;
                        async move {
                            let mut stream = resp.bytes_stream();
                            while let Some(chunk) = stream.next().await {
                                let Ok(chunk) = chunk.inspect_err(|e| {
                                    tracing::error!(
                                        "failed to get chunk for {}: {:?}",
                                        memory.mid,
                                        e
                                    )
                                }) else {
                                    return;
                                };

                                if let Err(e) = file.write_all(&chunk).await {
                                    tracing::error!(
                                        "failed to write chunk for {}: {:?}",
                                        memory.mid,
                                        e
                                    );
                                    return;
                                }
                            }
                        }
                        .instrument(info_span!("Writing...", memory.mid))
                        .await
                    }
                }

                let Ok(output) = Command::new("exiftool")
                    .arg(format!(
                        "-DateTimeOriginal={}",
                        memory.datetime.strftime("%Y:%m:%d %H:%M:%S")
                    ))
                    .arg(format!(
                        "-OffsetTimeOriginal={}",
                        memory.datetime.strftime("%:z")
                    ))
                    .arg(format!(
                        "-GPSLatitude={}",
                        memory.latitude.trim_start_matches('-')
                    ))
                    .arg(format!(
                        "-GPSLatitudeRef={}",
                        if memory.latitude.starts_with('-') {
                            "S"
                        } else {
                            "N"
                        }
                    ))
                    .arg(format!(
                        "-GPSLongitude={}",
                        memory.longitude.trim_start_matches('-')
                    ))
                    .arg(format!(
                        "-GPSLongitudeRef={}",
                        if memory.longitude.starts_with('-') {
                            "W"
                        } else {
                            "E"
                        }
                    ))
                    .arg("-overwrite_original")
                    .arg(final_filepath)
                    .tap(|cmd| tracing::debug!("{:?}", cmd))
                    .output()
                    .await
                    .inspect_err(|e| {
                        tracing::error!("failed to spawn `exiftool` for {}: {:?}", memory.mid, e)
                    })
                else {
                    return;
                };

                if !output.status.success() {
                    tracing::error!(
                        "failed to run `exiftool` for {}: {} / {}",
                        memory.mid,
                        String::from_utf8_lossy(&output.stderr),
                        String::from_utf8_lossy(&output.stdout),
                    );
                    return;
                }
            }
            .then(|_| async move {
                Span::current().pb_inc(1);
            })
        })
        .buffer_unordered(5)
        .collect::<Vec<_>>()
        .await;

    Ok(())
}
