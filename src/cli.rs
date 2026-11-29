use std::{
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use clap::{Parser, Subcommand};

use crate::{
    cache::{Cache, CacheError},
    config::Config,
    retention::{Retention, RetentionConfig},
};

#[derive(Debug, Parser)]
#[command(version, about = "Local DeepSeek Files API image offloading proxy")]
pub struct Cli {
    #[arg(long, help = "校验并打印脱敏配置后退出（兼容旧入口）")]
    pub check_config: bool,

    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    #[command(about = "启动本机代理")]
    Run,
    #[command(about = "校验并打印脱敏配置后退出")]
    CheckConfig,
    #[command(about = "管理本地 file_id 元数据缓存")]
    Cache {
        #[command(subcommand)]
        command: CacheCommand,
    },
}

#[derive(Debug, Subcommand)]
pub enum CacheCommand {
    #[command(about = "输出缓存条目、临近过期数和总字节数")]
    Stats,
    #[command(about = "删除全部缓存元数据")]
    Clear,
    #[command(about = "立即执行过期、容量和临时文件清扫")]
    Sweep,
}

pub async fn run_cache_command(
    config: &Config,
    command: CacheCommand,
) -> Result<(), Box<dyn std::error::Error>> {
    let cache = Cache::open(&config.cache_path).await?;
    match command {
        CacheCommand::Stats => {
            let stats = cache
                .stats(now_unix()?, config.cache_refresh_margin_secs)
                .await?;
            println!(
                "entries={} expiring_soon={} bytes={}",
                stats.entries, stats.expiring_soon, stats.bytes
            );
        }
        CacheCommand::Clear => {
            let removed = cache.clear().await?;
            println!("entries_removed={removed}");
        }
        CacheCommand::Sweep => {
            let retention = Retention::new(Arc::new(cache), RetentionConfig::from_config(config));
            let stats = retention.sweep_once().await;
            println!(
                "expired_removed={} capacity_removed={} temp_removed={} temp_failed={} cache_failed={}",
                stats.cache.expired_removed,
                stats.cache.capacity_removed,
                stats.temp_removed,
                stats.temp_failed,
                stats.cache_failed
            );
        }
    }
    Ok(())
}

fn now_unix() -> Result<i64, Box<dyn std::error::Error>> {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| CacheError::ValueOutOfRange)?;
    i64::try_from(elapsed.as_secs()).map_err(|_| CacheError::ValueOutOfRange.into())
}
