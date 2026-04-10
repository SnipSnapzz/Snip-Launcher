mod auth;
mod config;
mod gui;
mod instance_creation;
mod launcher;
mod minecraft_native;
mod model;
mod ui;

use anyhow::Context;
use clap::{Args, Parser, Subcommand};
use std::path::PathBuf;
use tracing_subscriber;

#[derive(Parser)]
#[command(name = "snip_launcher")]
#[command(author = "Snip Launcher")]
#[command(version = "0.1.0")]
#[command(about = "Snip Launcher - Prism-style AFK launcher in Rust", long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,

    #[arg(long, global = true)]
    config: Option<PathBuf>,
}

#[derive(Subcommand)]
enum Commands {
    Gui,
    Instances,
    Grid,
    Accounts,
    Proxies,
    Login(LoginCommand),
    CreateInstance(CreateInstanceCommand),
    Assign(AssignCommand),
    Launch(LaunchCommand),
}

#[derive(Args)]
struct LoginCommand {
    #[arg(long, default_value_t = true)]
    open_browser: bool,
}

#[derive(Args)]
struct CreateInstanceCommand {
    #[arg(long)]
    name: String,

    #[arg(long)]
    version: String,

    #[arg(long)]
    path: Option<PathBuf>,

    #[arg(long, default_value = "default")]
    icon_key: String,

    #[arg(long)]
    loader_uid: Option<String>,

    #[arg(long)]
    loader_version: Option<String>,

    #[arg(long)]
    java_path: Option<String>,
}

#[derive(Args)]
struct AssignCommand {
    #[arg(long)]
    instance_id: String,

    #[arg(long)]
    account_id: Option<String>,

    #[arg(long, default_value_t = false)]
    clear_account: bool,

    #[arg(long)]
    proxy_id: Option<String>,

    #[arg(long, default_value_t = false)]
    clear_proxy: bool,
}

#[derive(Args)]
struct LaunchCommand {
    #[arg(long)]
    instance_id: Option<String>,

    #[arg(long, default_value_t = false)]
    all_assigned: bool,

    #[arg(long, default_value_t = false)]
    headless: bool,

    #[arg(long)]
    account_id: Option<String>,

    #[arg(long)]
    proxy_id: Option<String>,

    #[arg(long)]
    extra_args: Vec<String>,

    #[arg(long, default_value_t = 4)]
    max_concurrency: usize,
}

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt::init();
    let cli = Cli::parse();

    let config_path = cli
        .config
        .unwrap_or_else(crate::config::default_config_path);

    if matches!(cli.command.as_ref(), None | Some(Commands::Gui)) {
        return gui::run(config_path);
    }
    let command = cli.command.expect("handled GUI case above");

    let runtime = tokio::runtime::Runtime::new().context("Failed to create async runtime")?;
    runtime.block_on(async move {
        let mut launcher = launcher::Launcher::new(config_path.clone())
            .await
            .context("Failed to initialize launcher")?;

        match command {
            Commands::Gui => {}
            Commands::Instances => {
                ui::render_instances_table(launcher.list_instances());
            }
            Commands::Grid => {
                ui::render_instance_assignment_grid(
                    launcher.list_instances(),
                    &launcher.config.accounts,
                    &launcher.config.proxies,
                );
            }
            Commands::Accounts => {
                ui::render_accounts_table(&launcher.config.accounts);
            }
            Commands::Proxies => {
                ui::render_proxies_table(&launcher.config.proxies);
            }
            Commands::Login(args) => {
                let name = launcher.login_microsoft_account(args.open_browser).await?;
                println!("Added Microsoft account: {}", name);
            }
            Commands::CreateInstance(args) => {
                let instance_id = launcher
                    .create_instance(launcher::CreateInstanceInput {
                        name: args.name,
                        version: args.version,
                        target_dir: args.path.unwrap_or_default(),
                        icon_key: args.icon_key,
                        loader_uid: args.loader_uid,
                        loader_version: args.loader_version,
                        java_path: args.java_path,
                    })
                    .await?;
                println!("Created Prism instance with id {}", instance_id);
            }
            Commands::Assign(args) => {
                if args.clear_account {
                    launcher.assign_account(&args.instance_id, None)?;
                    println!(
                        "Cleared account assignment for instance {}",
                        args.instance_id
                    );
                } else if let Some(account_id) = args.account_id {
                    launcher.assign_account(&args.instance_id, Some(account_id))?;
                    println!("Assigned account to instance {}", args.instance_id);
                }

                if args.clear_proxy {
                    launcher.assign_proxy(&args.instance_id, None)?;
                    println!("Cleared proxy assignment for instance {}", args.instance_id);
                } else if let Some(proxy_id) = args.proxy_id {
                    launcher.assign_proxy(&args.instance_id, Some(proxy_id))?;
                    println!("Assigned proxy to instance {}", args.instance_id);
                }
                launcher.save().await?;
            }
            Commands::Launch(args) => {
                if args.all_assigned {
                    let requests = launcher.build_assigned_launch_requests(
                        args.headless,
                        args.proxy_id.clone(),
                        args.extra_args.clone(),
                    );
                    let launches = launcher.resolve_launches(requests)?;
                    if launches.is_empty() {
                        println!("No assigned instances found to launch.");
                        return Ok(());
                    }
                    ui::render_launch_plan_table(&launches);
                    launcher
                        .execute_resolved_launches(launches, args.max_concurrency)
                        .await?;
                } else {
                    let instance_id = args
                        .instance_id
                        .clone()
                        .context("Missing --instance-id (or use --all-assigned)")?;
                    let request = model::LaunchRequest {
                        instance_id,
                        account_id: args.account_id.clone(),
                        headless: args.headless,
                        proxy_id: args.proxy_id.clone(),
                        extra_args: args.extra_args.clone(),
                    };
                    let launch = launcher.resolve_launch(request)?;
                    ui::render_launch_plan_table(&[launch.clone()]);
                    launcher
                        .execute_resolved_launches(vec![launch], 1)
                        .await?;
                }
            }
        };

        Ok(())
    })
}
