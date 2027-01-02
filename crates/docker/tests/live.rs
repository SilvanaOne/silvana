//! The crate against a real Docker server. It pulls a small public image and starts containers from it.

use docker::{ContainerConfig, DockerManager};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const IMAGE: &str = "busybox:1.37";

fn container(script: &str) -> ContainerConfig {
    ContainerConfig {
        image_name: IMAGE.to_string(),
        image_source: IMAGE.to_string(),
        command: ["sh", "-c", script].map(String::from).to_vec(),
        env_vars: [("SESSION_ID".to_string(), "s-1".to_string())].into(),
        port_bindings: Default::default(),
        volume_binds: vec![],
        timeout_seconds: 40,
        memory_limit_mb: Some(64),
        cpu_cores: None,
        network_mode: None,
        requires_tee: false,
        extra_hosts: None,
    }
}

#[tokio::test]
#[ignore = "live: needs a Docker server"]
async fn containers_run_and_are_removed() -> TestResult {
    let docker = DockerManager::new(false)?;
    let digest = docker.load_image(IMAGE, false).await?;
    assert!(digest.starts_with("sha256:") && digest.len() == 71, "{digest}");
    let missing = docker.load_image("busybox:no-such-tag", false).await;
    assert!(missing.is_err(), "{missing:?}");

    let result = docker.run_container(&container("echo out $SESSION_ID; cat /sys/fs/cgroup/memory.max; exit 3")).await?;
    assert_eq!((result.exit_code, result.logs.as_str()), (3, "out s-1\n67108864\n"));
    let result = docker.run_container(&container("echo warning >&2; sleep 2; printf end")).await?;
    assert_eq!((result.exit_code, result.logs.as_str()), (0, "warning\nend"));
    // Longer than one piece of the answer, so several pieces have to be put together.
    let result = docker.run_container(&container("seq 1 30000")).await?;
    let numbers = (1..=30000).map(|number| format!("{number}\n")).collect::<String>();
    assert!(result.logs == numbers, "{} instead of {} bytes", result.logs.len(), numbers.len());

    let slow = ContainerConfig { timeout_seconds: 2, ..container("trap 'exit 0' TERM; echo started; while :; do sleep 0.1; done") };
    let error = docker.run_container(&slow).await.map_err(|e| e.to_string());
    assert!(matches!(&error, Err(text) if text.contains("timeout after 2 seconds") && text.contains("started")), "{error:?}");
    assert_eq!(docker.list_running_silvana_containers().await?, []);

    let watcher = DockerManager::new(true)?;
    let result = watcher.run_container(&container("sleep 2; echo seen; exit 4")).await?;
    assert_eq!((result.exit_code, result.logs.as_str()), (4, "seen\n"));

    // The coordinator stops what still runs when it is told to end.
    let endless = container("trap 'echo bye; exit 5' TERM; echo ready; while :; do sleep 0.1; done");
    let stop = async {
        for _ in 0..100 {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            let found = docker.list_running_silvana_containers().await?;
            if let Some((id, _)) = found.first()
                && docker.get_container_logs_safe(id).await.is_some_and(|logs| logs.contains("ready"))
            {
                return Ok::<_, docker::DockerError>(docker.fetch_and_stop_silvana_containers(true).await);
            }
        }
        Ok(vec![])
    };
    let (result, stopped) = tokio::join!(docker.run_container(&endless), stop);
    let stopped = stopped?;
    assert!(matches!(stopped.as_slice(), [(_, name, logs)] if name.starts_with("/silvana-busybox-1.37-") && logs == "ready\n"), "{stopped:?}");
    println!("the one who waited got {:?}", result.map(|result| (result.exit_code, result.logs)).map_err(|e| e.to_string()));
    assert_eq!(docker.list_running_silvana_containers().await?, []);
    Ok(())
}
