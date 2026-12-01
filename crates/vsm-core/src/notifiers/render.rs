//! Dual-format (HTML + plain text) email alert renderer with XSS escaping,
//! `url_guard` link validation, 3-tier promo code rendering, and `"立即下单"` CTA.

use std::fmt::Write as _;

use chrono::{DateTime, Utc};

use crate::domain::{apply_promo_discount_cents, AggregatedPromo, MonitorTarget, RenderedAlert};
use crate::url_guard::validate_http_url;

/// Input context for rendering restock, price-drop, fault, or test alerts.
#[derive(Debug, Clone)]
pub enum AlertContext<'a> {
    Restock {
        target: &'a MonitorTarget,
        promos: &'a [AggregatedPromo],
    },
    PriceDrop {
        target: &'a MonitorTarget,
        previous_cents: i64,
        current_cents: i64,
        promos: &'a [AggregatedPromo],
    },
    Fault {
        vendor_slug: &'a str,
        group_name: &'a str,
        external_gid: &'a str,
        consecutive_failures: i32,
        error_summary: &'a str,
    },
    TestEmail {
        service_name: &'a str,
        sent_at: DateTime<Utc>,
    },
}

/// Escapes HTML special characters to prevent markup injection.
#[must_use]
pub fn escape_html(raw: &str) -> String {
    let mut escaped = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            other => escaped.push(other),
        }
    }
    escaped
}

/// Formats integer cents into a human-readable currency amount (e.g., `798`, `"USD"` -> `"$7.98 USD"`).
#[must_use]
pub fn format_cents(cents: i64, currency: &str) -> String {
    let sign = if cents < 0 { "-" } else { "" };
    let abs = cents.unsigned_abs();
    let whole = abs / 100;
    let frac = abs % 100;
    let sym = match currency.to_ascii_uppercase().as_str() {
        "USD" => "$",
        "EUR" => "€",
        "GBP" => "£",
        "CNY" | "RMB" | "JPY" => "¥",
        _ => "",
    };
    if sym.is_empty() {
        format!("{sign}{whole}.{frac:02} {currency}")
    } else {
        format!("{sign}{sym}{whole}.{frac:02} {currency}")
    }
}

/// Renders a `RenderedAlert` containing both plain-text and HTML bodies.
#[must_use]
pub fn render_alert(ctx: &AlertContext<'_>) -> RenderedAlert {
    match ctx {
        AlertContext::Restock { target, promos } => render_restock(target, promos),
        AlertContext::PriceDrop {
            target,
            previous_cents,
            current_cents,
            promos,
        } => render_price_drop(target, *previous_cents, *current_cents, promos),
        AlertContext::Fault {
            vendor_slug,
            group_name,
            external_gid,
            consecutive_failures,
            error_summary,
        } => render_fault(
            vendor_slug,
            group_name,
            external_gid,
            *consecutive_failures,
            error_summary,
        ),
        AlertContext::TestEmail {
            service_name,
            sent_at,
        } => render_test_email(service_name, *sent_at),
    }
}

fn render_restock(target: &MonitorTarget, promos: &[AggregatedPromo]) -> RenderedAlert {
    let price_label = if target.price_display.trim().is_empty() {
        target
            .price_amount_cents
            .map(|c| format_cents(c, &target.price_currency))
            .unwrap_or_else(|| "N/A".to_owned())
    } else {
        target.price_display.clone()
    };

    let subject = format!(
        "[补货提醒] {} ({}) 现已有货 — {}",
        target.name, target.region_code, price_label
    );

    let safe_order_url = validate_http_url(target.effective_order_url()).ok();
    let safe_store_url = validate_http_url(&target.store_url).ok();

    let mut text = String::new();
    let _ = writeln!(text, "VPS 补货提醒");
    let _ = writeln!(text, "套餐名称: {}", target.name);
    let _ = writeln!(
        text,
        "商家 / 分组: {} (gid={})",
        target.vendor_slug, target.external_gid
    );
    let _ = writeln!(text, "地区: {}", target.region_code);
    let _ = writeln!(text, "价格: {} ({})", price_label, target.billing_cycle);
    if !target.specs.is_empty() {
        let _ = writeln!(text, "配置: {}", target.specs.join(" | "));
    }
    append_promos_text(
        &mut text,
        promos,
        target.price_amount_cents,
        &target.price_currency,
    );
    if let Some(url) = &safe_order_url {
        let _ = writeln!(text, "立即下单: {url}");
    }
    if let Some(url) = &safe_store_url {
        let _ = writeln!(text, "商品页: {url}");
    }

    let badge_html = "<span style=\"display:inline-block;padding:4px 10px;border-radius:999px;background:#10b981;color:#ffffff;font-size:12px;font-weight:700;\">补货到货 IN STOCK</span>";
    let body_html = build_target_html_body(
        badge_html,
        &target.name,
        target,
        &price_label,
        None,
        promos,
        safe_order_url.as_deref(),
        safe_store_url.as_deref(),
    );

    let html_body = wrap_email_shell(&subject, &body_html);
    RenderedAlert {
        subject,
        text_body: text,
        html_body,
    }
}

fn render_price_drop(
    target: &MonitorTarget,
    previous_cents: i64,
    current_cents: i64,
    promos: &[AggregatedPromo],
) -> RenderedAlert {
    let prev_str = format_cents(previous_cents, &target.price_currency);
    let cur_str = format_cents(current_cents, &target.price_currency);
    let subject = format!(
        "[降价提醒] {} ({}) {} -> {}",
        target.name, target.region_code, prev_str, cur_str
    );

    let safe_order_url = validate_http_url(target.effective_order_url()).ok();
    let safe_store_url = validate_http_url(&target.store_url).ok();

    let mut text = String::new();
    let _ = writeln!(text, "VPS 降价提醒");
    let _ = writeln!(text, "套餐名称: {}", target.name);
    let _ = writeln!(text, "原价: {prev_str}");
    let _ = writeln!(text, "现价: {cur_str} ({})", target.billing_cycle);
    let _ = writeln!(text, "地区: {}", target.region_code);
    if !target.specs.is_empty() {
        let _ = writeln!(text, "配置: {}", target.specs.join(" | "));
    }
    append_promos_text(
        &mut text,
        promos,
        target.price_amount_cents,
        &target.price_currency,
    );
    if let Some(url) = &safe_order_url {
        let _ = writeln!(text, "立即下单: {url}");
    }
    if let Some(url) = &safe_store_url {
        let _ = writeln!(text, "商品页: {url}");
    }

    let badge_html = "<span style=\"display:inline-block;padding:4px 10px;border-radius:999px;background:#3b82f6;color:#ffffff;font-size:12px;font-weight:700;\">价格下降 PRICE DROP</span>";
    let delta_html = format!(
        "<p style=\"margin:8px 0 0;font-size:14px;color:#475569;\">原价 <s>{}</s> &rarr; 现价 <strong style=\"color:#0f766e;\">{}</strong></p>",
        escape_html(&prev_str),
        escape_html(&cur_str)
    );
    let body_html = build_target_html_body(
        badge_html,
        &target.name,
        target,
        &cur_str,
        Some(&delta_html),
        promos,
        safe_order_url.as_deref(),
        safe_store_url.as_deref(),
    );

    let html_body = wrap_email_shell(&subject, &body_html);
    RenderedAlert {
        subject,
        text_body: text,
        html_body,
    }
}

fn render_fault(
    vendor_slug: &str,
    group_name: &str,
    external_gid: &str,
    consecutive_failures: i32,
    error_summary: &str,
) -> RenderedAlert {
    let subject = format!(
        "[探测故障] {vendor_slug} / {group_name} (gid={external_gid}) 连续失败 {consecutive_failures} 次"
    );

    let mut text = String::new();
    let _ = writeln!(text, "VPS 监控探测故障告警");
    let _ = writeln!(text, "商家: {vendor_slug}");
    let _ = writeln!(text, "分组: {group_name} (gid={external_gid})");
    let _ = writeln!(text, "连续失败次数: {consecutive_failures}");
    let _ = writeln!(text, "错误摘要: {error_summary}");

    let body_html = format!(
        "<div style=\"margin-bottom:12px;\">\
            <span style=\"display:inline-block;padding:4px 10px;border-radius:999px;background:#ef4444;color:#ffffff;font-size:12px;font-weight:700;\">探测故障 PROBE FAULT</span>\
        </div>\
        <h2 style=\"margin:0 0 12px;font-size:20px;color:#0f172a;\">{}</h2>\
        <table role=\"presentation\" style=\"width:100%;border-collapse:collapse;font-size:14px;\">\
            <tr><td style=\"padding:6px 0;color:#64748b;\">商家</td><td style=\"padding:6px 0;font-weight:600;\">{}</td></tr>\
            <tr><td style=\"padding:6px 0;color:#64748b;\">分组 ID</td><td style=\"padding:6px 0;font-weight:600;\">{}</td></tr>\
            <tr><td style=\"padding:6px 0;color:#64748b;\">连续失败</td><td style=\"padding:6px 0;font-weight:600;color:#dc2626;\">{}</td></tr>\
        </table>\
        <div style=\"margin-top:12px;padding:12px;border-radius:8px;background:#fef2f2;border:1px solid #fecaca;color:#991b1b;font-family:monospace;font-size:13px;\">{}</div>",
        escape_html(group_name),
        escape_html(vendor_slug),
        escape_html(external_gid),
        consecutive_failures,
        escape_html(error_summary)
    );

    RenderedAlert {
        subject: subject.clone(),
        text_body: text,
        html_body: wrap_email_shell(&subject, &body_html),
    }
}

fn render_test_email(service_name: &str, sent_at: DateTime<Utc>) -> RenderedAlert {
    let subject = format!("[测试邮件] {service_name} SMTP 通知通道测试成功");
    let timestamp = sent_at.to_rfc3339();
    let text_body = format!(
        "您好，\n\n这是来自 {service_name} 的 SMTP 测试邮件。\n发送时间 (UTC): {timestamp}\n\n如果您收到此邮件，说明 SMTP 通知配置正确且可用。\n"
    );
    let body_html = format!(
        "<div style=\"margin-bottom:12px;\">\
            <span style=\"display:inline-block;padding:4px 10px;border-radius:999px;background:#0284c7;color:#ffffff;font-size:12px;font-weight:700;\">TEST NOTIFICATION</span>\
        </div>\
        <h2 style=\"margin:0 0 10px;font-size:20px;color:#0f172a;\">{} SMTP 配置测试成功</h2>\
        <p style=\"margin:0;font-size:14px;line-height:1.6;color:#334155;\">您的邮件通知渠道已通过连接与发送验证。发送时间 (UTC): <code>{}</code></p>",
        escape_html(service_name),
        escape_html(&timestamp)
    );

    RenderedAlert {
        subject: subject.clone(),
        text_body,
        html_body: wrap_email_shell(&subject, &body_html),
    }
}

fn append_promos_text(
    out: &mut String,
    promos: &[AggregatedPromo],
    price_cents: Option<i64>,
    currency: &str,
) {
    if promos.is_empty() {
        return;
    }
    let _ = writeln!(out, "可用优惠码:");
    for promo in promos {
        let _ = write!(out, "  - [{}] {}", promo.code, promo.discount_label);
        if let Some(discounted) = price_cents
            .and_then(|c| apply_promo_discount_cents(c, promo.discount_type, promo.discount_value))
        {
            let _ = write!(out, " — 折后参考价 {}", format_cents(discounted, currency));
        }
        if let Some(notes) = &promo.notes {
            let trimmed = notes.trim();
            if !trimmed.is_empty() {
                let _ = write!(out, " ({trimmed})");
            }
        }
        let _ = writeln!(out);
    }
}

#[allow(clippy::too_many_arguments)]
fn build_target_html_body(
    badge_html: &str,
    title: &str,
    target: &MonitorTarget,
    price_label: &str,
    extra_price_html: Option<&str>,
    promos: &[AggregatedPromo],
    safe_order_url: Option<&str>,
    safe_store_url: Option<&str>,
) -> String {
    let mut html = String::new();
    let _ = write!(
        html,
        "<div style=\"margin-bottom:12px;\">{badge_html}</div>"
    );
    let _ = write!(
        html,
        "<h2 style=\"margin:0 0 8px;font-size:20px;color:#0f172a;\">{}</h2>",
        escape_html(title)
    );
    let _ = write!(
        html,
        "<p style=\"margin:0;font-size:16px;font-weight:700;color:#0f766e;\">{} <span style=\"font-weight:400;font-size:13px;color:#64748b;\">/ {}</span></p>",
        escape_html(price_label),
        escape_html(&target.billing_cycle)
    );
    if let Some(extra) = extra_price_html {
        html.push_str(extra);
    }

    let _ = write!(
        html,
        "<table role=\"presentation\" style=\"width:100%;margin-top:14px;border-collapse:collapse;font-size:13px;\">\
            <tr><td style=\"padding:5px 0;color:#64748b;\">商家 / 分组</td><td style=\"padding:5px 0;color:#0f172a;\">{} (gid={})</td></tr>\
            <tr><td style=\"padding:5px 0;color:#64748b;\">地区</td><td style=\"padding:5px 0;color:#0f172a;\">{}</td></tr>",
        escape_html(&target.vendor_slug),
        escape_html(&target.external_gid),
        escape_html(&target.region_code),
    );
    if !target.specs.is_empty() {
        let _ = write!(
            html,
            "<tr><td style=\"padding:5px 0;color:#64748b;vertical-align:top;\">规格</td><td style=\"padding:5px 0;color:#0f172a;\">{}</td></tr>",
            escape_html(&target.specs.join(" · "))
        );
    }
    html.push_str("</table>");

    if !promos.is_empty() {
        html.push_str("<div style=\"margin-top:14px;padding:12px;border-radius:8px;background:#f8fafc;border:1px solid #e2e8f0;\">");
        html.push_str("<div style=\"font-size:13px;font-weight:700;color:#0f172a;margin-bottom:6px;\">当前生效优惠码</div>");
        for promo in promos {
            let _ = write!(
                html,
                "<div style=\"margin:4px 0;font-size:13px;color:#334155;\">\
                    <code style=\"padding:2px 6px;border-radius:4px;background:#e0f2fe;color:#0369a1;font-weight:700;\">{}</code> \
                    <span>{}</span>",
                escape_html(&promo.code),
                escape_html(&promo.discount_label),
            );
            if let Some(discounted) = target.price_amount_cents.and_then(|c| {
                apply_promo_discount_cents(c, promo.discount_type, promo.discount_value)
            }) {
                let _ = write!(
                    html,
                    " <strong style=\"color:#059669;\">(折后参考价 {})</strong>",
                    escape_html(&format_cents(discounted, &target.price_currency))
                );
            }
            if let Some(notes) = &promo.notes {
                if !notes.trim().is_empty() {
                    let _ = write!(
                        html,
                        " <span style=\"color:#64748b;\">({})</span>",
                        escape_html(notes.trim())
                    );
                }
            }
            html.push_str("</div>");
        }
        html.push_str("</div>");
    }

    if safe_order_url.is_some() || safe_store_url.is_some() {
        html.push_str("<div style=\"margin-top:18px;\">");
        if let Some(url) = safe_order_url {
            let _ = write!(
                html,
                "<a href=\"{}\" target=\"_blank\" rel=\"noopener noreferrer\" \
                 style=\"display:inline-block;padding:10px 18px;margin-right:10px;border-radius:8px;background:#0f766e;color:#ffffff;text-decoration:none;font-size:14px;font-weight:700;\">立即下单</a>",
                escape_html(url)
            );
        }
        if let Some(url) = safe_store_url {
            let _ = write!(
                html,
                "<a href=\"{}\" target=\"_blank\" rel=\"noopener noreferrer\" \
                 style=\"display:inline-block;padding:10px 16px;border-radius:8px;background:#e2e8f0;color:#0f172a;text-decoration:none;font-size:14px;font-weight:600;\">商品页</a>",
                escape_html(url)
            );
        }
        html.push_str("</div>");
    }

    html
}

fn wrap_email_shell(title: &str, inner_html: &str) -> String {
    format!(
        "<!DOCTYPE html>\
        <html lang=\"zh-CN\">\
        <head>\
            <meta charset=\"utf-8\">\
            <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
            <meta name=\"color-scheme\" content=\"light dark\">\
            <title>{}</title>\
        </head>\
        <body style=\"margin:0;padding:24px;background:#f1f5f9;font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',Roboto,Helvetica,Arial,sans-serif;\">\
            <table role=\"presentation\" style=\"max-width:600px;margin:0 auto;width:100%;border-collapse:collapse;\">\
                <tr>\
                    <td style=\"background:#ffffff;border-radius:12px;padding:24px;border:1px solid #e2e8f0;\">\
                        {inner_html}\
                    </td>\
                </tr>\
            </table>\
        </body>\
        </html>",
        escape_html(title)
    )
}
