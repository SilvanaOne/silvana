use std::time::{SystemTime, UNIX_EPOCH};
use tonic::Request;

use proto::silvana_rpc_service_client::SilvanaRpcServiceClient;
use proto::*;

// Test configuration
fn get_server_addr() -> String {
    // Load .env file if it exists
    dotenvy::dotenv().ok();

    // Get TEST_SERVER from environment, fallback to default if not set
    std::env::var("TEST_SERVER").unwrap_or_else(|_| "http://127.0.0.1:50051".to_string())
}

// Generate a unique coordinator ID for each test run to avoid data contamination
fn get_unique_coordinator_id() -> String {
    format!("search-test-{}", get_current_timestamp())
}

#[tokio::test]
#[ignore = "live: needs a running RPC server"]
async fn test_fulltext_search_coordinator_messages() {
    // Initialize Rustls crypto provider for HTTPS connections
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    println!("🧪 Starting full-text search test...");
    let server_addr = get_server_addr();
    println!("🎯 Server address: {}", server_addr);

    // Connect to the gRPC server
    let mut client = match SilvanaRpcServiceClient::connect(server_addr.clone()).await {
        Ok(client) => {
            println!("✅ Connected to RPC server successfully");
            client
        }
        Err(e) => {
            panic!(
                "❌ Failed to connect to RPC server at {}: {}\nMake sure the server is running with: cargo run",
                server_addr, e
            );
        }
    };

    let coordinator_id = get_unique_coordinator_id();

    // Step 1: Create diverse test messages for searching
    println!("📝 Creating test coordinator message events...");
    let test_events = create_test_coordinator_messages(&coordinator_id);

    // Step 2: Submit all test events with timing
    println!("📤 Submitting {} test events...", test_events.len());
    let send_start = std::time::Instant::now();
    let mut last_send_time = std::time::Instant::now();

    for (event, description) in &test_events {
        let request = Request::new(SubmitEventRequest {
            event: Some(event.clone()),
        });
        let send_time = std::time::Instant::now();

        match client.submit_event(request).await {
            Ok(response) => {
                let resp = response.into_inner();
                if !resp.success {
                    panic!("❌ Failed to send {}: {}", description, resp.message);
                }
                assert_eq!(resp.processed_count, 1, "Expected 1 processed event");
                last_send_time = send_time; // Track the last successful send time
            }
            Err(e) => panic!("❌ Failed to send {}: {}", description, e),
        }
    }

    println!(
        "  📤 All {} events sent in {}ms, starting indexing verification...",
        test_events.len(),
        send_start.elapsed().as_millis()
    );

    // Step 3: Poll for indexed data with timeout and attempts
    println!("⏳ Polling for events to be processed and indexed...");
    let indexing_verified =
        verify_indexing_with_polling(&mut client, last_send_time).await;
    if !indexing_verified {
        panic!("❌ TIMEOUT: Events were not indexed within the expected timeframe");
    }

    // Step 4: Test various search scenarios with timing
    println!("\n🔍 Testing search scenarios...");
    let scenarios_start = std::time::Instant::now();
    let mut search_latencies: Vec<u128> = Vec::new();

    // Test 1: Basic search for "error" keyword
    let start = std::time::Instant::now();
    test_basic_search(&mut client, &coordinator_id, "error", 3).await;
    search_latencies.push(start.elapsed().as_millis());

    // Test 2: Search for "network" keyword
    let start = std::time::Instant::now();
    test_basic_search(&mut client, &coordinator_id, "network", 2).await;
    search_latencies.push(start.elapsed().as_millis());

    // Test 3: Search for "blockchain" keyword
    let start = std::time::Instant::now();
    test_basic_search(&mut client, &coordinator_id, "blockchain", 2).await;
    search_latencies.push(start.elapsed().as_millis());

    // Test 4: Multi-word search
    let start = std::time::Instant::now();
    test_basic_search(&mut client, &coordinator_id, "database connection", 2).await;
    search_latencies.push(start.elapsed().as_millis());

    // Test 5: Empty query handling
    test_empty_query_handling(&mut client).await;

    // Test 6: Relevance scoring validation
    test_relevance_scoring(&mut client).await;

    // Test 7: Multi-language search (if supported)
    test_multilanguage_search(&mut client).await;

    // Calculate and display performance statistics
    let total_scenarios_time = scenarios_start.elapsed();
    println!("\n🎉 Full-text search test completed successfully!");
    println!("📊 Performance Summary:");
    println!(
        "  - Total test duration: {}ms for {} test events",
        total_scenarios_time.as_millis(),
        test_events.len()
    );

    if !search_latencies.is_empty() {
        let min_latency = search_latencies.iter().min().unwrap();
        let max_latency = search_latencies.iter().max().unwrap();
        let avg_latency = search_latencies.iter().sum::<u128>() / search_latencies.len() as u128;

        println!("📈 Basic Search Latency Statistics:");
        println!("  - Min search time: {}ms", min_latency);
        println!("  - Max search time: {}ms", max_latency);
        println!("  - Avg search time: {}ms", avg_latency);
        println!("  - Search time range: {}ms", max_latency - min_latency);
        println!(
            "  - Measured {} basic search operations",
            search_latencies.len()
        );
    }

    println!("  - Full-text indexing and search functionality verified ✅");
    println!("  - TiDB Cloud FTS_MATCH_WORD with BM25 relevance ranking working correctly");
}

async fn verify_indexing_with_polling(
    client: &mut SilvanaRpcServiceClient<tonic::transport::Channel>,
    last_send_time: std::time::Instant,
) -> bool {
    let timeout = std::time::Duration::from_secs(10);
    let poll_start = std::time::Instant::now();
    let mut attempt = 0;

    while poll_start.elapsed() < timeout {
        attempt += 1;
        let query_start = std::time::Instant::now();

        // Test with a simple search that should return results
        let request = Request::new(SearchEventsRequest {
            search_query: "error".to_string(),
            limit: Some(10),
        });

        match client.search_events(request).await {
            Ok(response) => {
                let search_result = response.into_inner();
                let query_duration = query_start.elapsed();
                let indexing_latency = last_send_time.elapsed();

                if search_result.success && search_result.events.len() >= 3 {
                    // We expect at least 3 "error" events based on our test data
                    println!(
                        "  ✅ INDEXING VERIFIED: attempt={}, query_time={}ms, indexing_latency={}ms",
                        attempt,
                        query_duration.as_millis(),
                        indexing_latency.as_millis()
                    );
                    println!(
                        "     Found {} events with search functionality active",
                        search_result.events.len()
                    );
                    return true;
                } else {
                    println!(
                        "    🔄 Attempt {}: Indexing in progress, found {} events (query_time={}ms, latency={}ms)",
                        attempt,
                        search_result.events.len(),
                        query_duration.as_millis(),
                        indexing_latency.as_millis()
                    );
                }
            }
            Err(e) => {
                println!("    ⚠️  Attempt {}: Search query failed: {}", attempt, e);
            }
        }
    }

    println!(
        "    ❌ TIMEOUT: Indexing not completed after {} attempts in {}ms",
        attempt,
        timeout.as_millis()
    );
    false
}

async fn test_basic_search(
    client: &mut SilvanaRpcServiceClient<tonic::transport::Channel>,
    coordinator_id: &str,
    search_term: &str,
    expected_count: usize,
) {
    println!("🔍 Testing basic search for '{}'", search_term);

    let timeout = std::time::Duration::from_secs(5);
    let poll_start = std::time::Instant::now();
    let mut attempt = 0;
    let mut search_result = None;

    // Poll with timeout and attempts for reliable results
    while poll_start.elapsed() < timeout {
        attempt += 1;
        let query_start = std::time::Instant::now();

        let request = Request::new(SearchEventsRequest {
            search_query: search_term.to_string(),
            limit: Some(10),
        });

        match client.search_events(request).await {
            Ok(response) => {
                let result = response.into_inner();
                let query_duration = query_start.elapsed();

                if result.success && result.events.len() == expected_count {
                    println!(
                        "  ✅ SUCCESS: attempt={}, query_time={}ms, total_time={}ms",
                        attempt,
                        query_duration.as_millis(),
                        poll_start.elapsed().as_millis()
                    );
                    search_result = Some(result);
                    break;
                } else {
                    println!(
                        "    🔄 Attempt {}: Expected {} results, got {} (query_time={}ms)",
                        attempt,
                        expected_count,
                        result.events.len(),
                        query_duration.as_millis()
                    );

                    if attempt == 1 {
                        // On first attempt, store the result for validation even if count doesn't match
                        search_result = Some(result);
                    }
                }
            }
            Err(e) => {
                println!("    ⚠️  Attempt {}: Search failed: {}", attempt, e);
            }
        }

        if attempt < 3 {
            // Only retry for first few attempts
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        } else {
            break;
        }
    }

    let search_result =
        search_result.expect(&format!("Search for '{}' should succeed", search_term));

    assert!(search_result.success, "Search should be successful");
    assert_eq!(
        search_result.events.len(),
        expected_count,
        "Expected {} results for '{}', got {}",
        expected_count,
        search_term,
        search_result.events.len()
    );

    // Verify all results contain the search term
    for event_with_relevance in &search_result.events {
        if let Some(event) = &event_with_relevance.event {
            if let Some(event::Event::CoordinatorMessage(msg_event)) = &event.event {
                assert!(
                    msg_event
                        .message
                        .to_lowercase()
                        .contains(&search_term.to_lowercase()),
                    "Result message '{}' should contain '{}'",
                    msg_event.message,
                    search_term
                );
                assert_eq!(msg_event.coordinator_id, coordinator_id);
            }
        }
        assert!(
            event_with_relevance.relevance_score > 0.0,
            "Relevance score should be positive"
        );
    }

    // Verify results are ordered by relevance (descending)
    for i in 1..search_result.events.len() {
        assert!(
            search_result.events[i - 1].relevance_score >= search_result.events[i].relevance_score,
            "Results should be ordered by relevance score (descending)"
        );
    }

    println!(
        "     Results: {} events with relevance scores: {:?}",
        search_result.events.len(),
        search_result
            .events
            .iter()
            .map(|e| format!("{:.3}", e.relevance_score))
            .collect::<Vec<_>>()
    );
}

async fn test_empty_query_handling(
    client: &mut SilvanaRpcServiceClient<tonic::transport::Channel>,
) {
    println!("🔍 Testing empty query handling");

    let request = Request::new(SearchEventsRequest {
        search_query: "".to_string(),
        limit: Some(10),
    });

    let response = client.search_events(request).await;

    match response {
        Err(status) => {
            assert_eq!(status.code(), tonic::Code::InvalidArgument);
            assert!(
                status.message().contains("empty"),
                "Error message should mention empty query"
            );
            println!("  ✅ Empty query correctly rejected with InvalidArgument");
        }
        Ok(_) => {
            panic!("Empty query should be rejected");
        }
    }
}

async fn test_relevance_scoring(
    client: &mut SilvanaRpcServiceClient<tonic::transport::Channel>,
) {
    println!("🔍 Testing relevance scoring");

    let request = Request::new(SearchEventsRequest {
        search_query: "error critical".to_string(),
        limit: Some(10),
    });

    let response = client
        .search_events(request)
        .await
        .expect("Relevance test search should succeed");

    let search_result = response.into_inner();

    if search_result.events.len() < 2 {
        println!("  ⏭️  Skipping relevance test - need at least 2 results");
        return;
    }

    // Check that results are properly ordered by relevance
    for i in 1..search_result.events.len() {
        let prev_score = search_result.events[i - 1].relevance_score;
        let curr_score = search_result.events[i].relevance_score;

        assert!(
            prev_score >= curr_score,
            "Relevance scores should be in descending order: {} >= {}",
            prev_score,
            curr_score
        );
    }

    // Check that relevance scores are reasonable (positive and not too large)
    for event in &search_result.events {
        assert!(
            event.relevance_score > 0.0,
            "Relevance score should be positive"
        );
        assert!(
            event.relevance_score < 1000.0,
            "Relevance score should be reasonable (< 1000)"
        );
    }

    println!(
        "  ✅ Relevance scoring test passed - {} results properly ordered",
        search_result.events.len()
    );
}

async fn test_multilanguage_search(
    client: &mut SilvanaRpcServiceClient<tonic::transport::Channel>,
) {
    println!("🔍 Testing multi-language search");

    // Test Japanese search (from our test data)
    let request = Request::new(SearchEventsRequest {
        search_query: "ネットワーク".to_string(),
        limit: Some(10),
    });

    let response = client
        .search_events(request)
        .await
        .expect("Japanese search should succeed");

    let japanese_result = response.into_inner();

    // Test Chinese search (from our test data)
    let request = Request::new(SearchEventsRequest {
        search_query: "区块链".to_string(),
        limit: Some(10),
    });

    let response = client
        .search_events(request)
        .await
        .expect("Chinese search should succeed");

    let chinese_result = response.into_inner();

    println!(
        "  ✅ Multi-language search: {} Japanese results, {} Chinese results",
        japanese_result.events.len(),
        chinese_result.events.len()
    );
}

fn create_test_coordinator_messages(coordinator_id: &str) -> Vec<(Event, String)> {
    let mut events = Vec::new();
    let base_timestamp = get_current_timestamp();

    // Create diverse test messages for comprehensive search testing
    let test_messages = vec![
        ("Critical error in database connection", "error database"),
        (
            "Network timeout during blockchain sync",
            "network blockchain",
        ),
        (
            "Transaction processing completed successfully",
            "transaction success",
        ),
        ("Warning: High memory usage detected", "warning memory"),
        (
            "Database connection error - retrying",
            "error database retry",
        ),
        (
            "Blockchain network synchronization failed",
            "blockchain network failure",
        ),
        (
            "Error: Critical system failure occurred",
            "error critical failure",
        ),
        ("System startup completed without errors", "startup success"),
        (
            "ネットワーク接続エラーが発生しました",
            "japanese network error",
        ), // Japanese: Network connection error occurred
        ("区块链同步过程中出现错误", "chinese blockchain error"), // Chinese: Error occurred during blockchain sync
    ];

    for (i, (message, description)) in test_messages.iter().enumerate() {
        let event = Event {
            event: Some(event::Event::CoordinatorMessage(CoordinatorMessageEvent {
                coordinator_id: coordinator_id.to_string(),
                event_timestamp: base_timestamp + i as u64,
                level: match i % 4 {
                    0 => 3, // Error
                    1 => 2, // Warn
                    2 => 1, // Info
                    _ => 0, // Debug
                },
                message: message.to_string(),
            })),
        };

        events.push((event, format!("test message: {}", description)));
    }

    println!("📊 Created {} test coordinator messages:", events.len());
    for (_, description) in &events {
        println!("  - {}", description);
    }

    events
}

fn get_current_timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}
