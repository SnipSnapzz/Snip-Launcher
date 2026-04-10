use crate::model::{Account, Instance, ProxyConfig, ResolvedLaunch};
use prettytable::{row, Table};
use std::collections::HashMap;

pub fn render_instances_table(instances: &[Instance]) {
    let mut table = Table::new();
    table.add_row(row![
        "ID",
        "Name",
        "Version",
        "Assigned Account",
        "Proxy",
        "Headless",
        "Status"
    ]);

    for instance in instances {
        table.add_row(row![
            instance.id,
            instance.name,
            instance.version,
            instance.assigned_account.as_deref().unwrap_or("<none>"),
            instance.proxy_id.as_deref().unwrap_or("<none>"),
            instance.headless,
            format!("{:?}", instance.status)
        ]);
    }

    table.printstd();
}

pub fn render_instance_assignment_grid(
    instances: &[Instance],
    accounts: &[Account],
    proxies: &[ProxyConfig],
) {
    let account_names: HashMap<&str, &str> = accounts
        .iter()
        .map(|account| (account.id.as_str(), account.name.as_str()))
        .collect();
    let proxy_names: HashMap<&str, &str> = proxies
        .iter()
        .map(|proxy| (proxy.id.as_str(), proxy.name.as_str()))
        .collect();

    let mut table = Table::new();
    table.add_row(row![
        "Instance ID",
        "Name",
        "Version",
        "Path",
        "Assigned Account",
        "Assigned Proxy",
        "Headless",
        "Status"
    ]);

    for instance in instances {
        let account = instance
            .assigned_account
            .as_deref()
            .and_then(|id| account_names.get(id).copied())
            .unwrap_or("<none>");
        let proxy = instance
            .proxy_id
            .as_deref()
            .and_then(|id| proxy_names.get(id).copied())
            .unwrap_or("<none>");

        table.add_row(row![
            instance.id,
            instance.name,
            instance.version,
            instance.path,
            account,
            proxy,
            instance.headless,
            format!("{:?}", instance.status),
        ]);
    }

    table.printstd();
}

pub fn render_accounts_table(accounts: &[Account]) {
    let mut table = Table::new();
    table.add_row(row!["ID", "Name", "Provider"]);

    for account in accounts {
        table.add_row(row![account.id, account.name, account.provider]);
    }

    table.printstd();
}

pub fn render_proxies_table(proxies: &[ProxyConfig]) {
    let mut table = Table::new();
    table.add_row(row!["ID", "Name", "Host", "Port", "Enabled"]);

    for proxy in proxies {
        table.add_row(row![
            proxy.id,
            proxy.name,
            proxy.host,
            proxy.port,
            proxy.enabled
        ]);
    }

    table.printstd();
}

pub fn render_launch_plan_table(launches: &[ResolvedLaunch]) {
    let mut table = Table::new();
    table.add_row(row![
        "Instance", "Version", "Account", "Proxy", "Headless", "Args",
    ]);

    for launch in launches {
        table.add_row(row![
            launch.instance_name,
            launch.version,
            launch.account_name.as_deref().unwrap_or("<none>"),
            launch.proxy_name.as_deref().unwrap_or("<none>"),
            launch.headless,
            launch.extra_args.join(" "),
        ]);
    }

    table.printstd();
}
