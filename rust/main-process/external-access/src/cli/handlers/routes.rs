use super::{
    arg_id,
    format::{af_id, cell, family_name, json, number, rib_id, table},
    select, BmpSession, Group, Output,
};
use netnexus_core::{BmpQuery, BmpReader};
use serde_json::{json, Value};
use std::fmt::Write;

const PAGE_SIZE: usize = 25;

// Retain only the resolved scope and filters while paging, never the result set.
pub(super) struct Pager {
    query: BmpQuery,
    input: Value,
}

impl BmpSession {
    pub(super) async fn routes(
        &mut self,
        reader: &BmpReader,
        group: Group,
        args: &Value,
    ) -> Result<Output, String> {
        let client = self.client(reader, args).await?;
        let rows = self.rows(reader, group, Some(&client)).await?;
        let owner = select(group, rows, arg_id(args, Group::Client)?, args)?;
        let mut input = json!({});
        input["client"] = client;
        let (query, detail) = if group == Group::Session {
            input["session"] = owner;
            input["af"] = af_id(args["af"].as_str().unwrap_or_default())?.into();
            input["ribType"] = rib_id(args["ribType"].as_str().unwrap_or_default())?.into();
            (BmpQuery::Routes, BmpQuery::RouteDetail)
        } else {
            input["instance"] = owner;
            (BmpQuery::InstanceRoutes, BmpQuery::InstanceRouteDetail)
        };
        let state = args["routeState"]
            .as_str()
            .unwrap_or("active")
            .to_ascii_lowercase();
        if !matches!(state.as_str(), "active" | "stale" | "all") {
            return Err("state必须是active|stale|all".into());
        }
        if let Some(key) = args["routeKey"].as_str() {
            if has_null_path(key) {
                return Err("route-key path-id must use 0 instead of null.".into());
            }
            // A key can include quoted JSON and whitespace. The backend looks up
            // the exact opaque string; apply the requested state to its one result.
            input["routeKey"] = key.into();
            let mut route = reader
                .query(detail, input)
                .await
                .map_err(|e| e.to_string())?;
            if state != "all" && route["routeState"] != state {
                route = Value::Null;
            }
            if !route.is_null() {
                normalize(&mut route);
            }
            if args["verbose"] == true {
                return Ok(Output::done(json(&route)));
            }
            let list = if route.is_null() {
                Vec::new()
            } else {
                vec![route]
            };
            return Ok(render(&list, 1, 1, list.len(), &Value::Null));
        }
        input["routeState"] = state.into();
        input["prefixFilter"] = args["prefixFilter"].as_str().unwrap_or_default().into();
        input["pageSize"] = PAGE_SIZE.into();
        self.route_page(reader, Pager { query, input }, 1).await
    }

    pub(super) async fn route_page(
        &mut self,
        reader: &BmpReader,
        mut pager: Pager,
        page: usize,
    ) -> Result<Output, String> {
        pager.input["page"] = page.into();
        let mut result = reader
            .query(pager.query, pager.input.clone())
            .await
            .map_err(|e| e.to_string())?;
        let total = number(&result["total"]).unwrap_or_default() as usize;
        let summary = result["summary"].take();
        let list = result["list"].as_array_mut().ok_or("BMP查询失败")?;
        for route in list.iter_mut() {
            normalize(route);
        }
        let output = render(list, page, PAGE_SIZE, total, &summary);
        if output.more.is_some() {
            self.pager = Some(pager);
        }
        Ok(output)
    }
}

const NULL_PATH_PREFIX: &str = "null|";
const MASK_FIELD: usize = 3;

fn has_null_path(key: &str) -> bool {
    key.get(..NULL_PATH_PREFIX.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(NULL_PATH_PREFIX))
}

fn normalize(route: &mut Value) {
    let path_id = number(&route["pathId"]).unwrap_or(0);
    route["pathId"] = path_id.into();
    if route["rd"].is_null() || route["rd"] == "" {
        route["rd"] = "0:0".into();
    }
    match route["routeKey"].as_str().filter(|s| !s.is_empty()) {
        Some(key) if has_null_path(key) && key.split('|').nth(MASK_FIELD).is_some() => {
            route["routeKey"] = format!("0|{}", &key[NULL_PATH_PREFIX.len()..]).into();
        }
        None if !route["ip"].is_null() && !route["mask"].is_null() => {
            route["routeKey"] = format!(
                "{path_id}|{}|{}|{}",
                cell(&route["rd"]),
                cell(&route["ip"]),
                cell(&route["mask"])
            )
            .into();
        }
        _ => {}
    }
}

fn render(rows: &[Value], page: usize, size: usize, total: usize, summary: &Value) -> Output {
    let start = page.saturating_sub(1).saturating_mul(size);
    let displayed = start.saturating_add(rows.len()).min(if total > 0 {
        total
    } else {
        page.saturating_mul(size)
    });
    let mut text =
        format!("Page: {page}, PageSize: {size}, Total: {total}, Displayed: {displayed}\r\n");
    if !summary.is_null() {
        let _ = write!(text, "Summary: {summary}\r\n");
    }
    text.push_str("\r\n");
    let records = rows
        .iter()
        .map(|row| {
            let prefix = if row["ip"].is_null() {
                &row["displayPrefix"]
            } else {
                &row["ip"]
            };
            vec![
                cell(&row["routeState"]),
                family_name(row),
                cell(prefix),
                cell(&row["rd"]),
                cell(&row["nextHop"]),
                cell(&row["routeKey"]),
            ]
        })
        .collect();
    text.push_str(&table(
        &["State", "AF", "Prefix", "RD", "NextHop", "RouteKey"],
        records,
    ));
    Output {
        text,
        more: (!rows.is_empty() && displayed < total).then_some((displayed, total)),
    }
}
