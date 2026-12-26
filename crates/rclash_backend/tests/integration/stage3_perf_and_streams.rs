use futures::stream;
use futures::StreamExt;
use rclash_backend::{
    batch_logs_stream, filter_rules_indices, throttle_connections_stream, ConnectionsTracker,
    StreamPlan, StreamViewMode,
};
use rclash_core::buffers::{LogBuffer, LOG_BUFFER_CAP};
use rclash_core::models::{
    ConnectionMetadata, ConnectionRecord, ConnectionSnapshot, ConnectionSortColumn,
    ConnectionStatusFilter, LogEntry, LogLevel, RuleEntry, SortDirection,
};
use std::time::{Duration, Instant};

fn make_connections(count: usize) -> ConnectionSnapshot {
    let connections = (0..count)
        .map(|i| ConnectionRecord {
            id: format!("conn-{i:04}"),
            metadata: ConnectionMetadata {
                network: if i % 2 == 0 { "tcp" } else { "udp" }.into(),
                conn_type: "HTTPS".into(),
                source_ip: "127.0.0.1".into(),
                destination_ip: format!("10.0.{}.{}", (i / 256) % 256, i % 256).into(),
                source_port: format!("{}", 40000 + (i % 10000)).into(),
                destination_port: "443".into(),
                host: format!("host-{i:04}.example.com").into(),
                process: if i % 3 == 0 { "curl" } else { "firefox" }.into(),
                process_path: String::new(),
                remote_destination: Default::default(),
            },
            upload: (i as u64 + 1) * 128,
            download: (count - i) as u64 * 256,
            start: format!("2026-12-10T10:00:{:02}Z", i % 60),
            chains: vec!["Tokyo-01".into(), "Proxy".into()],
            rule: "DOMAIN-SUFFIX".into(),
            rule_payload: "example.com".into(),
            rule_index: None,
                failure: None,
                timing: None,
        })
        .collect();
    ConnectionSnapshot {
        download_total: 50_000_000,
        upload_total: 10_000_000,
        connections,
    }
}

#[test]
fn connections_tracker_1000_connections_sort_filter_and_closed_transition() {
    let mut tracker = ConnectionsTracker::new();
    let snap1 = make_connections(1_000);
    tracker.ingest(snap1, 100);
    assert_eq!(tracker.active_count(), 1_000);
    assert_eq!(tracker.closed_count(), 0);

    // Second snapshot drops 100 connections -> moved to closed
    let snap2 = make_connections(900);
    tracker.ingest(snap2, 101);
    assert_eq!(tracker.active_count(), 900);
    assert_eq!(tracker.closed_count(), 100);

    let sorted = tracker.filter_and_sort(
        ConnectionStatusFilter::Active,
        "curl",
        &[(ConnectionSortColumn::Download, SortDirection::Descending)],
    );
    assert!(!sorted.is_empty());
    assert!(sorted
        .windows(2)
        .all(|w| w[0].record.download >= w[1].record.download));

    let closed_rows = tracker.filter_and_sort(ConnectionStatusFilter::Closed, "", &[]);
    assert_eq!(closed_rows.len(), 100);
    assert!(closed_rows.iter().all(|r| !r.active));
}

#[test]
fn rules_100k_filter_completes_quickly() {
    let rules: Vec<RuleEntry> = (0..100_000)
        .map(|i| RuleEntry {
            index: None,
            extra: None,
            rule_type: if i % 3 == 0 {
                "DOMAIN-SUFFIX".into()
            } else {
                "IP-CIDR".into()
            },
            payload: format!("sub{i}.domain{}.com", i % 500).into(),
            proxy: if i % 5 == 0 {
                "DIRECT".into()
            } else {
                "Proxy".into()
            },
            size: Some(1),
        })
        .collect();

    let start = Instant::now();
    let matched = filter_rules_indices(&rules, "domain42.com");
    let elapsed = start.elapsed();
    assert_eq!(matched.len(), 200);
    assert!(
        elapsed < Duration::from_millis(150),
        "100k rule filter took {elapsed:?}"
    );
}

#[tokio::test]
async fn connections_stream_throttles_to_at_most_2hz() {
    let bursts = (0..12).map(|_| {
        Ok(ConnectionSnapshot {
            download_total: 100,
            upload_total: 50,
            connections: vec![],
        })
    });
    let upstream = stream::unfold((0usize, bursts), |(idx, mut iter)| async move {
        let item = iter.next()?;
        if idx > 0 {
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        Some((item, (idx + 1, iter)))
    });
    let mut throttled = throttle_connections_stream(Box::pin(upstream));
    let mut emitted = 0usize;
    while let Some(res) = throttled.next().await {
        res.unwrap();
        emitted += 1;
    }
    // 11 * 30ms = 330ms total -> first item immediate + at most 1 coalesced flush = <= 3
    assert!(
        emitted <= 3,
        "expected <= 3 emissions at 2Hz, got {emitted}"
    );
}

#[tokio::test(start_paused = true)]
async fn logs_stream_batches_at_4hz_and_ring_buffer_caps_at_5000() {
    let upstream = stream::unfold(0usize, |i| async move {
        if i >= 120 {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(8)).await;
        Some((
            Ok(LogEntry {
                level: LogLevel::Info,
                payload: format!("burst log {i}"),
                timestamp_secs: i as u64,
            }),
            i + 1,
        ))
    });
    let mut batched = batch_logs_stream(Box::pin(upstream));
    let mut batches = 0usize;
    let mut total = 0usize;
    let mut ring = LogBuffer::default();
    while let Some(res) = batched.next().await {
        let items = res.unwrap();
        batches += 1;
        total += items.len();
        for item in items {
            ring.push(item);
        }
    }
    assert_eq!(total, 120);
    assert!(
        (4..=5).contains(&batches),
        "expected 4–5 batches for 120 items, got {batches}"
    );

    for i in 0..5_500 {
        ring.push(LogEntry {
            level: LogLevel::Debug,
            payload: format!("extra {i}"),
            timestamp_secs: i as u64,
        });
    }
    assert_eq!(ring.len(), LOG_BUFFER_CAP);
}

#[test]
fn window_closed_without_menubar_has_zero_active_ws() {
    let plan = StreamPlan::for_mode(StreamViewMode::WindowClosed {
        keep_traffic_for_menubar: false,
    });
    assert_eq!(plan.active_ws_count(), 0);
}
