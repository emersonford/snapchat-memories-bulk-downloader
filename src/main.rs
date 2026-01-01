use std::{
    io::Cursor,
    path::{Path, PathBuf},
    rc::Rc,
};

use anyhow::{Context, Result};
use html5ever::{parse_document, tendril::TendrilSink};
use jiff::{Zoned, civil::DateTime, tz::TimeZone};
use markup5ever_rcdom::{Node, NodeData, RcDom};
use tracing::Span;
use tracing::info_span;
use tracing::instrument;
use tracing_indicatif::IndicatifLayer;
use tracing_indicatif::span_ext::IndicatifSpanExt;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use url::Url;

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
        .with(tracing_subscriber::fmt::layer().with_writer(indicatif_layer.get_stderr_writer()))
        .with(indicatif_layer)
        .init();

    let header_span = info_span!("header");
    let Some(path) = std::env::args().nth(1).map(|p| PathBuf::from(p)) else {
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

    println!("{:?}", memories);

    Ok(())
}
