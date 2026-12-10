use super::*;
use axum::extract::OriginalUri;
use pulse_storage::protocol::ProtocolQuery;

pub(crate) struct PublicQuery<T>(pub T);
impl<S: Send + Sync, T: serde::de::DeserializeOwned> axum::extract::FromRequestParts<S>
    for PublicQuery<T>
{
    type Rejection = AppError;
    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &S,
    ) -> Result<Self, Self::Rejection> {
        Query::<T>::from_request_parts(parts, state)
            .await
            .map(|Query(q)| Self(q))
            .map_err(|_| StorageError::InvalidQuery.into())
    }
}

pub fn extend_openapi(mut doc: Value) -> Value {
    let page = doc["paths"]["/api/v1/events"].clone();
    let observatory = doc["paths"]["/api/v1/observatory"].clone();
    for path in [
        "chain-info",
        "sidechain-proposals",
        "sidechain-proposals/{id}",
        "sidechain-instances",
        "sidechain-instances/{id}",
        "sidechain-instances/{id}/ctip",
        "sidechains/{slot}/activity",
        "sidechains/{slot}/instances",
        "deposits",
        "withdrawal-bundles",
        "withdrawal-bundles/{id}",
        "bundle-attempts",
        "bundle-attempts/{id}",
        "ctip/history",
        "protocol-messages",
        "bmm/history",
        "bmm/commitments",
        "bmm/confirmed",
        "activity",
        "observations",
        "search",
        "runs",
        "runs/{id}",
        "snapshot-groups",
        "observation-failures",
        "snapshot-groups/{id}",
        "datasets/{dataset}/events/{id}/occurrences",
        "sidechains/{slot}",
        "export",
    ] {
        let mut definition = if path == "sidechains/{slot}" {
            observatory.clone()
        } else {
            page.clone()
        };
        definition["get"]["operationId"] =
            json!(path.replace('/', "_").replace(['{', '}', '-'], ""));
        definition["get"]["summary"] =
            json!(format!("Read {} from the local Observatory dataset", path));
        if let Some(params) = definition["get"]["parameters"].as_array_mut() {
            for name in ["id", "slot", "dataset"] {
                if path.contains(&format!("{{{name}}}")) {
                    params.push(json!({"name":name,"in":"path","required":true,"schema":{"type":if name=="slot"{"integer"}else{"string"}}}));
                }
            }
        }
        if path == "export" {
            if let Some(params) = definition["get"]["parameters"].as_array_mut() {
                params.push(json!({"name":"resource","in":"query","required":true,"schema":{"type":"string"}}));
                params.push(json!({"name":"format","in":"query","schema":{"type":"string","enum":["json","csv"],"default":"json"}}));
            }
            definition["get"]["responses"]["200"]["content"] = json!({"application/json":{"schema":{"type":"object","required":["context","items","truncated"],"properties":{"context":{"$ref":"#/components/schemas/ProtocolContext"},"items":{"type":"array","items":{"$ref":"#/components/schemas/ProtocolItem"}},"truncated":{"type":"boolean"}}}},"text/csv":{"schema":{"type":"string"}}});
        }
        doc["paths"][format!("/api/v1/{path}")] = definition;
    }
    describe_responses(&mut doc);
    doc
}

/// OpenAPI requires a description on every response, and utoipa 6 leaves it
/// out when the annotation gives none, so fill it with the status's reason
/// phrase.
fn describe_responses(doc: &mut Value) {
    let Some(paths) = doc["paths"].as_object_mut() else {
        return;
    };
    for operation in paths.values_mut().filter_map(Value::as_object_mut) {
        for responses in operation
            .values_mut()
            .filter_map(|op| op["responses"].as_object_mut())
        {
            for (code, response) in responses.iter_mut() {
                let missing = response["description"].as_str().is_none_or(str::is_empty);
                if missing {
                    let reason = code
                        .parse::<u16>()
                        .ok()
                        .and_then(|code| StatusCode::from_u16(code).ok())
                        .and_then(|status| status.canonical_reason())
                        .unwrap_or("Response");
                    response["description"] = json!(reason);
                }
            }
        }
    }
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/observatory", get(observatory))
        .route("/api/v1/chain-info", get(list))
        .route("/api/v1/sidechain-proposals", get(list))
        .route("/api/v1/sidechain-proposals/{id}", get(detail))
        .route("/api/v1/sidechain-instances", get(list))
        .route("/api/v1/sidechain-instances/{id}", get(detail))
        .route("/api/v1/sidechain-instances/{id}/ctip", get(instance_ctip))
        .route("/api/v1/sidechains/{slot}", get(sidechain))
        .route("/api/v1/sidechains/{slot}/activity", get(slot_activity))
        .route("/api/v1/sidechains/{slot}/instances", get(slot_instances))
        .route("/api/v1/sidechains/{slot}/dataset", get(sidechain_dataset))
        .route("/api/v1/sidechains/{slot}/stats", get(sidechain_stats))
        .route("/api/v1/network", get(network))
        .route("/api/v1/deposits", get(list))
        .route("/api/v1/withdrawal-bundles", get(list))
        .route("/api/v1/withdrawal-bundles/{id}", get(bundle))
        .route("/api/v1/bundle-attempts", get(list))
        .route("/api/v1/bundle-attempts/{id}", get(detail))
        .route("/api/v1/ctip/history", get(list))
        .route("/api/v1/protocol-messages", get(list))
        .route("/api/v1/bmm/history", get(list))
        .route("/api/v1/bmm", get(bmm))
        .route("/api/v1/summary", get(summary))
        .route("/api/v1/bmm/commitments", get(list))
        .route("/api/v1/bmm/confirmed", get(list))
        .route("/api/v1/activity", get(list))
        .route("/api/v1/observations", get(list))
        .route("/api/v1/events", get(list))
        .route("/api/v1/search", get(list))
        .route("/api/v1/export", get(export))
        .route("/api/v1/runs", get(provenance))
        .route("/api/v1/observation-failures", get(provenance))
        .route("/api/v1/runs/{id}", get(provenance_detail))
        .route("/api/v1/snapshot-groups", get(provenance))
        .route("/api/v1/snapshot-groups/{id}", get(provenance_detail))
        .route(
            "/api/v1/datasets/{dataset}/events/{id}/occurrences",
            get(occurrences),
        )
}

#[utoipa::path(get,path="/api/v1/observatory",params(ProtocolQuery),responses((status=200,body=ObservatoryResponse),(status=400,body=ApiError)),tag="pulse")]
pub async fn observatory(
    State(s): State<AppState>,
    PublicQuery(q): PublicQuery<ProtocolQuery>,
) -> Result<Json<ObservatoryResponse>, AppError> {
    Ok(Json(
        pulse_storage::protocol::observatory(&s.pool, q).await?,
    ))
}
#[utoipa::path(get,path="/api/v1/bmm",params(pulse_storage::protocol::BmmQuery),responses((status=200,body=BmmMetricsResponse),(status=400,body=ApiError)),tag="pulse")]
pub async fn bmm(
    State(s): State<AppState>,
    PublicQuery(q): PublicQuery<pulse_storage::protocol::BmmQuery>,
) -> Result<Json<BmmMetricsResponse>, AppError> {
    Ok(Json(pulse_storage::bmm::metrics(&s.pool, q).await?))
}
#[utoipa::path(get,path="/api/v1/summary",params(pulse_storage::protocol::SummaryQuery),responses((status=200,body=SummaryResponse),(status=400,body=ApiError)),tag="pulse")]
pub async fn summary(
    State(s): State<AppState>,
    PublicQuery(q): PublicQuery<pulse_storage::protocol::SummaryQuery>,
) -> Result<Json<SummaryResponse>, AppError> {
    Ok(Json(pulse_storage::protocol::summary(&s.pool, q).await?))
}
async fn provenance(
    State(s): State<AppState>,
    OriginalUri(uri): OriginalUri,
    PublicQuery(q): PublicQuery<ProtocolQuery>,
) -> Result<Json<ProtocolPage>, AppError> {
    Ok(Json(
        pulse_storage::provenance::list(&s.pool, uri.path().trim_start_matches("/api/v1/"), q)
            .await?,
    ))
}
async fn provenance_detail(
    State(s): State<AppState>,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<String>,
    PublicQuery(mut q): PublicQuery<ProtocolQuery>,
) -> Result<Json<ProtocolPage>, AppError> {
    q.key = Some(id);
    let resource = uri
        .path()
        .trim_start_matches("/api/v1/")
        .split('/')
        .next()
        .ok_or(StorageError::InvalidQuery)?;
    let result = pulse_storage::provenance::list(&s.pool, resource, q).await?;
    if result.items.is_empty() {
        return Err(StorageError::NotFound.into());
    }
    Ok(Json(result))
}
async fn occurrences(
    State(s): State<AppState>,
    Path((dataset, id)): Path<(Uuid, i64)>,
    PublicQuery(mut q): PublicQuery<ProtocolQuery>,
) -> Result<Json<ProtocolPage>, AppError> {
    q.dataset = Some(dataset);
    q.key = Some(id.to_string());
    Ok(Json(
        pulse_storage::provenance::list(&s.pool, "event-occurrences", q).await?,
    ))
}
#[utoipa::path(get,path="/api/v1/events",params(ProtocolQuery),responses((status=200,body=ProtocolPage),(status=400,body=ApiError),(status=409,body=ApiError)),tag="pulse")]
pub async fn list(
    State(s): State<AppState>,
    OriginalUri(uri): OriginalUri,
    PublicQuery(q): PublicQuery<ProtocolQuery>,
) -> Result<Json<ProtocolPage>, AppError> {
    let resource = uri
        .path()
        .strip_prefix("/api/v1/")
        .ok_or(StorageError::InvalidQuery)?;
    if resource == "search" && q.q.as_ref().is_none_or(|s| s.trim().is_empty()) {
        return Err(StorageError::InvalidQuery.into());
    }
    Ok(Json(
        pulse_storage::protocol::list(&s.pool, resource, q).await?,
    ))
}
async fn detail(
    State(s): State<AppState>,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<String>,
    PublicQuery(mut q): PublicQuery<ProtocolQuery>,
) -> Result<Json<ProtocolPage>, AppError> {
    let resource = uri
        .path()
        .strip_prefix("/api/v1/")
        .and_then(|v| v.split('/').next())
        .ok_or(StorageError::InvalidQuery)?;
    q.key = Some(id);
    q.scope.get_or_insert_with(|| "all".into());
    let result = pulse_storage::protocol::list(&s.pool, resource, q).await?;
    if result.items.is_empty() && result.context.state != "catching_up" {
        return Err(StorageError::NotFound.into());
    }
    Ok(Json(result))
}
async fn bundle(
    State(s): State<AppState>,
    Path(id): Path<String>,
    PublicQuery(mut q): PublicQuery<ProtocolQuery>,
) -> Result<Json<ProtocolPage>, AppError> {
    q.q = Some(id);
    Ok(Json(
        pulse_storage::protocol::list(&s.pool, "withdrawal-bundles", q).await?,
    ))
}
async fn sidechain(
    State(s): State<AppState>,
    Path(slot): Path<i16>,
    PublicQuery(mut q): PublicQuery<ProtocolQuery>,
) -> Result<Json<ObservatoryResponse>, AppError> {
    q.slot = Some(slot);
    Ok(Json(
        pulse_storage::protocol::observatory(&s.pool, q).await?,
    ))
}
async fn slot_activity(
    State(s): State<AppState>,
    Path(slot): Path<i16>,
    PublicQuery(mut q): PublicQuery<ProtocolQuery>,
) -> Result<Json<ProtocolPage>, AppError> {
    q.slot = Some(slot);
    Ok(Json(
        pulse_storage::protocol::list(&s.pool, "activity", q).await?,
    ))
}
async fn slot_instances(
    State(s): State<AppState>,
    Path(slot): Path<i16>,
    PublicQuery(mut q): PublicQuery<ProtocolQuery>,
) -> Result<Json<ProtocolPage>, AppError> {
    q.slot = Some(slot);
    Ok(Json(
        pulse_storage::protocol::list(&s.pool, "sidechain-instances", q).await?,
    ))
}
async fn instance_ctip(
    State(s): State<AppState>,
    Path(id): Path<String>,
    PublicQuery(mut q): PublicQuery<ProtocolQuery>,
) -> Result<Json<ProtocolPage>, AppError> {
    let found = pulse_storage::protocol::list(
        &s.pool,
        "sidechain-instances",
        ProtocolQuery {
            dataset: q.dataset,
            key: Some(id.clone()),
            scope: Some("selected".into()),
            ..Default::default()
        },
    )
    .await?;
    let instance = found.items.first().ok_or(StorageError::NotFound)?;
    q.slot = instance.slot;
    q.dataset = Some(found.context.meta.dataset_id);
    q.scope = Some("selected".into());
    // Official snapshots are unanchored. The capture-time instance identity is
    // evidence; an inferred activation/ending height interval is not.
    q.instance_id = Some(id);
    // A later page reads the build its cursor pinned, which may precede the head.
    let first_page = q.cursor.is_none();
    let result = pulse_storage::protocol::list(&s.pool, "ctip/history", q).await?;
    if (first_page && result.context.build_id != found.context.build_id)
        || result.context.branch.revision != found.context.branch.revision
    {
        return Err(StorageError::StaleCursor.into());
    }
    Ok(Json(result))
}
#[derive(Deserialize)]
struct ExportQuery {
    resource: String,
    format: Option<String>,
}
fn csv_cell(v: &str) -> String {
    // CSV remains safe to open in spreadsheet tools; JSON preserves literal text.
    let safe = if v.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{v}")
    } else {
        v.to_owned()
    };
    format!("\"{}\"", safe.replace('"', "\"\""))
}
async fn export(
    State(s): State<AppState>,
    PublicQuery(q): PublicQuery<ExportQuery>,
    PublicQuery(query): PublicQuery<ProtocolQuery>,
) -> Result<Response, AppError> {
    let format = q.format.as_deref().unwrap_or("json");
    if !matches!(format, "json" | "csv") {
        return Err(StorageError::InvalidQuery.into());
    }
    let page = pulse_storage::protocol::export(&s.pool, &q.resource, query).await?;
    let truncated = page.next_cursor.is_some();
    let mut response = if format == "json" {
        Json(json!({"context":page.context,"items":page.items,"truncated":truncated}))
            .into_response()
    } else {
        let mut text = String::from(
            "id,entity_id,kind,slot,height,block_hash,quality,data,evidence,issue\r\n",
        );
        for i in &page.items {
            let fields = [
                i.id.clone(),
                i.entity_id.clone().unwrap_or_default(),
                i.kind.clone(),
                i.slot.map(|v| v.to_string()).unwrap_or_default(),
                i.height.map(|v| v.to_string()).unwrap_or_default(),
                i.hash.clone().unwrap_or_default(),
                i.quality.clone(),
                i.data.to_string(),
                serde_json::to_string(&i.evidence).unwrap_or_default(),
                i.issue.clone().unwrap_or_default(),
            ];
            text.push_str(
                &fields
                    .iter()
                    .map(|s| csv_cell(s))
                    .collect::<Vec<_>>()
                    .join(","),
            );
            text.push_str("\r\n");
        }
        (
            [(axum::http::header::CONTENT_TYPE, "text/csv; charset=utf-8")],
            text,
        )
            .into_response()
    };
    for (name, value) in [
        ("x-pulse-truncated", truncated.to_string()),
        (
            "x-pulse-revision",
            page.context.meta.pulse_revision.to_string(),
        ),
        (
            "x-pulse-generation",
            page.context.meta.projection_generation.to_string(),
        ),
    ] {
        response.headers_mut().insert(
            axum::http::HeaderName::from_static(name),
            HeaderValue::from_str(&value).map_err(|_| StorageError::InvalidProjection)?,
        );
    }
    response.headers_mut().insert(
        axum::http::header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&format!("attachment; filename=\"pulse-export.{format}\""))
            .map_err(|_| StorageError::InvalidQuery)?,
    );
    Ok(response)
}

/// Datasets read many rows in one snapshot; a few at a time keep the pool free for pages.
static DATASET_BUILDS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
#[derive(Deserialize)]
pub(crate) struct DatasetFormat {
    format: Option<String>,
}
fn csv_table(t: &DatasetTable) -> String {
    let mut text = t
        .columns
        .iter()
        .map(|c| csv_cell(&c.name))
        .collect::<Vec<_>>()
        .join(",");
    text.push_str("\r\n");
    for row in &t.rows {
        text.push_str(
            &row.iter()
                .map(|v| v.as_deref().map(csv_cell).unwrap_or_default())
                .collect::<Vec<_>>()
                .join(","),
        );
        text.push_str("\r\n");
    }
    text
}
fn dataset_zip(d: &SidechainDataset) -> Result<Vec<u8>, AppError> {
    use sha2::Digest as _;
    use std::io::Write as _;
    let failed = |_| AppError::from(StorageError::InvalidProjection);
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .unix_permissions(0o644);
    let mut files = vec![];
    for t in &d.tables {
        let name = format!("{}.csv", t.name);
        let text = csv_table(t);
        files.push(json!({
            "name": name,
            "description": t.description,
            "rows": t.rows.len(),
            "truncated": t.truncated,
            "sha256": hex::encode(sha2::Sha256::digest(text.as_bytes())),
            "columns": t.columns,
        }));
        zip.start_file(name, options).map_err(failed)?;
        zip.write_all(text.as_bytes())
            .map_err(|_| StorageError::InvalidProjection)?;
    }
    let c = &d.context;
    let manifest = json!({
        "about": "One sidechain slot as recorded by Drivechain - Observatory. Every file was read from the same build.",
        "network": c.meta.network_id,
        "dataset_id": c.meta.dataset_id,
        "slot": d.slot,
        "from_height": d.from_height,
        "to_height": d.to_height,
        "generated_at": d.generated_at,
        "build_id": c.build_id,
        "anchor_height": c.anchor_height,
        "anchor_hash": c.anchor_hash,
        "state": c.state,
        "notes": d.notes,
        "files": files,
        "context": c,
    });
    zip.start_file("manifest.json", options).map_err(failed)?;
    zip.write_all(
        &serde_json::to_vec_pretty(&manifest).map_err(|_| StorageError::InvalidProjection)?,
    )
    .map_err(|_| StorageError::InvalidProjection)?;
    Ok(zip.finish().map_err(failed)?.into_inner())
}
#[utoipa::path(get,path="/api/v1/sidechains/{slot}/dataset",params(("slot"=i16,Path,description="BIP300 slot, 0 to 255"),pulse_storage::dataset::DatasetQuery,("format"=Option<String>,Query,description="zip (default): one CSV per table plus manifest.json with row counts and SHA-256; json: the same tables in one document")),responses((status=200,body=SidechainDataset,description="JSON shown; format=zip returns application/zip"),(status=400,body=ApiError)),tag="pulse")]
pub async fn sidechain_dataset(
    State(s): State<AppState>,
    Path(slot): Path<i16>,
    PublicQuery(f): PublicQuery<DatasetFormat>,
    PublicQuery(q): PublicQuery<pulse_storage::dataset::DatasetQuery>,
) -> Result<Response, AppError> {
    let format = f.format.as_deref().unwrap_or("zip");
    if !matches!(format, "zip" | "json") {
        return Err(StorageError::InvalidQuery.into());
    }
    let _permit = DATASET_BUILDS
        .acquire()
        .await
        .map_err(|_| StorageError::InvalidProjection)?;
    let d = pulse_storage::dataset::sidechain(&s.pool, slot, q).await?;
    let truncated = d.tables.iter().any(|t| t.truncated);
    let name = format!(
        "observatory-{}-slot{}-{}.{format}",
        d.context.meta.network_id,
        slot,
        d.context
            .anchor_height
            .map_or("pending".into(), |h| h.to_string())
    );
    let mut response = if format == "json" {
        Json(&d).into_response()
    } else {
        (
            [(axum::http::header::CONTENT_TYPE, "application/zip")],
            dataset_zip(&d)?,
        )
            .into_response()
    };
    for (header, value) in [
        ("x-pulse-truncated", truncated.to_string()),
        (
            "x-pulse-revision",
            d.context.meta.pulse_revision.to_string(),
        ),
    ] {
        response.headers_mut().insert(
            axum::http::HeaderName::from_static(header),
            HeaderValue::from_str(&value).map_err(|_| StorageError::InvalidProjection)?,
        );
    }
    response.headers_mut().insert(
        axum::http::header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&format!("attachment; filename=\"{name}\""))
            .map_err(|_| StorageError::InvalidQuery)?,
    );
    Ok(response)
}

/// Stats read as many rows as a dataset; pages ask for them often, so a result is reused for a few seconds. Only a
/// few seconds: the deposit windows (24 h, 7 and 30 days) move with the clock even when the chain does not.
const STATS_TTL: std::time::Duration = std::time::Duration::from_secs(15);
type StatsKey = (Option<Uuid>, i16, Option<u32>);
static STATS: std::sync::LazyLock<crate::single_flight::TtlSingleFlight<StatsKey, SidechainStats>> =
    std::sync::LazyLock::new(|| crate::single_flight::TtlSingleFlight::new(STATS_TTL));
/// At most two different stats computations at once (each reads a dataset's worth of rows).
static STATS_BUILDS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
#[utoipa::path(get,path="/api/v1/sidechains/{slot}/stats",params(("slot"=i16,Path,description="BIP300 slot, 0 to 255"),pulse_storage::stats::StatsQuery),responses((status=200,body=SidechainStats),(status=400,body=ApiError)),tag="pulse")]
pub async fn sidechain_stats(
    State(s): State<AppState>,
    Path(slot): Path<i16>,
    PublicQuery(q): PublicQuery<pulse_storage::stats::StatsQuery>,
) -> Result<Json<std::sync::Arc<SidechainStats>>, AppError> {
    let key = (q.dataset, slot, q.window_blocks);
    let stats = STATS
        .get_or_compute(key, || async {
            let _permit = STATS_BUILDS
                .acquire()
                .await
                .map_err(|_| StorageError::InvalidProjection)?;
            pulse_storage::stats::sidechain(&s.pool, slot, q).await
        })
        .await?;
    Ok(Json(stats))
}
#[utoipa::path(get,path="/api/v1/network",params(pulse_storage::stats::NetworkQuery),responses((status=200,body=NetworkResponse),(status=400,body=ApiError)),tag="pulse")]
pub async fn network(
    State(s): State<AppState>,
    PublicQuery(q): PublicQuery<pulse_storage::stats::NetworkQuery>,
) -> Result<Json<NetworkResponse>, AppError> {
    Ok(Json(pulse_storage::stats::network(&s.pool, q).await?))
}
