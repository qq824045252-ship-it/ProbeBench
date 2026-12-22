//! Arrow/Parquet segment writers for `.spt/segments/*.parquet`.

use arrow::array::{
    ArrayRef, BinaryArray, Float64Array, Int64Array, StringArray, UInt32Array, UInt64Array,
    UInt8Array,
};
use arrow::datatypes::{DataType, Field, Schema};
use arrow::record_batch::RecordBatch;
use core_model::{BenchError, ErrorCode, RawEvent, SamplePoint};
use parquet::arrow::ArrowWriter;
use parquet::basic::Compression;
use parquet::file::properties::WriterProperties;
use std::fs::File;
use std::path::Path;
use std::sync::Arc;

fn parquet_err(action: &str, e: impl std::fmt::Display) -> BenchError {
    BenchError::new(
        ErrorCode::ProbeBusy,
        format!("parquet {action} failed: {e}"),
        "Check `.spt/segments/` permissions and free disk space.",
    )
}

pub fn samples_schema() -> Arc<Schema> {
    Arc::new(Schema::new(vec![
        Field::new("endpoint_id", DataType::Utf8, false),
        Field::new("channel_id", DataType::Utf8, false),
        Field::new("ts_ns", DataType::Int64, false),
        Field::new("value", DataType::Float64, false),
        Field::new("flags", DataType::UInt32, false),
    ]))
}

pub fn events_schema() -> Arc<Schema> {
    Arc::new(Schema::new(vec![
        Field::new("endpoint_id", DataType::Utf8, false),
        Field::new("ts_ns", DataType::Int64, false),
        Field::new("dir", DataType::Utf8, false),
        Field::new("payload", DataType::Binary, false),
        Field::new("flags", DataType::UInt32, false),
    ]))
}

pub fn digital_schema() -> Arc<Schema> {
    Arc::new(Schema::new(vec![
        Field::new("device_id", DataType::Utf8, false),
        Field::new("bank_id", DataType::UInt8, false),
        Field::new("ts_ns", DataType::Int64, false),
        Field::new("mask", DataType::UInt64, false),
    ]))
}

fn writer_props() -> WriterProperties {
    WriterProperties::builder()
        .set_compression(Compression::ZSTD(Default::default()))
        .build()
}

fn write_batch(path: &Path, schema: Arc<Schema>, batch: &RecordBatch) -> Result<u64, BenchError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| parquet_err("mkdir", e))?;
    }
    let file = File::create(path).map_err(|e| parquet_err("create", e))?;
    let mut writer = ArrowWriter::try_new(file, schema, Some(writer_props()))
        .map_err(|e| parquet_err("writer", e))?;
    writer.write(batch).map_err(|e| parquet_err("write", e))?;
    writer.close().map_err(|e| parquet_err("close", e))?;
    let size = std::fs::metadata(path)
        .map_err(|e| parquet_err("metadata", e))?
        .len();
    Ok(size)
}

pub fn write_samples_parquet(path: &Path, samples: &[SamplePoint]) -> Result<u64, BenchError> {
    let schema = samples_schema();
    let endpoint = StringArray::from_iter_values(samples.iter().map(|s| s.endpoint_id.0.as_str()));
    let channel = StringArray::from_iter_values(samples.iter().map(|s| s.channel_id.as_str()));
    let ts = Int64Array::from(samples.iter().map(|s| s.ts_ns).collect::<Vec<_>>());
    let value = Float64Array::from(samples.iter().map(|s| s.value).collect::<Vec<_>>());
    let flags = UInt32Array::from(samples.iter().map(|s| s.flags).collect::<Vec<_>>());
    let arrays: Vec<ArrayRef> = vec![
        Arc::new(endpoint),
        Arc::new(channel),
        Arc::new(ts),
        Arc::new(value),
        Arc::new(flags),
    ];
    let batch = RecordBatch::try_new(schema.clone(), arrays).map_err(|e| parquet_err("batch", e))?;
    write_batch(path, schema, &batch)
}

pub fn write_events_parquet(path: &Path, events: &[RawEvent]) -> Result<u64, BenchError> {
    let schema = events_schema();
    let endpoint = StringArray::from_iter_values(events.iter().map(|e| e.endpoint_id.0.as_str()));
    let ts = Int64Array::from(events.iter().map(|e| e.ts_ns).collect::<Vec<_>>());
    let dir = StringArray::from_iter_values(events.iter().map(|e| match e.dir {
        core_model::Direction::Rx => "rx",
        core_model::Direction::Tx => "tx",
    }));
    let payload = BinaryArray::from_iter(events.iter().map(|e| Some(e.payload.as_slice())));
    let flags = UInt32Array::from(events.iter().map(|e| e.flags).collect::<Vec<_>>());
    let arrays: Vec<ArrayRef> = vec![
        Arc::new(endpoint),
        Arc::new(ts),
        Arc::new(dir),
        Arc::new(payload),
        Arc::new(flags),
    ];
    let batch = RecordBatch::try_new(schema.clone(), arrays).map_err(|e| parquet_err("batch", e))?;
    write_batch(path, schema, &batch)
}

pub fn write_digital_parquet(
    path: &Path,
    rows: &[(String, u8, i64, u64)],
) -> Result<u64, BenchError> {
    let schema = digital_schema();
    let device = StringArray::from_iter_values(rows.iter().map(|r| r.0.as_str()));
    let bank = UInt8Array::from(rows.iter().map(|r| r.1).collect::<Vec<_>>());
    let ts = Int64Array::from(rows.iter().map(|r| r.2).collect::<Vec<_>>());
    let mask = UInt64Array::from(rows.iter().map(|r| r.3).collect::<Vec<_>>());
    let arrays: Vec<ArrayRef> = vec![
        Arc::new(device),
        Arc::new(bank),
        Arc::new(ts),
        Arc::new(mask),
    ];
    let batch = RecordBatch::try_new(schema.clone(), arrays).map_err(|e| parquet_err("batch", e))?;
    write_batch(path, schema, &batch)
}
