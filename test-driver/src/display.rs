// SPDX-FileCopyrightText: 2026 Mattia Egloff <mattia.egloff@pm.me>
//
// SPDX-License-Identifier: GPL-3.0-or-later

//! Display Helpers
//!
//! Terminal output formatting and styling.

use console::{Style, style};
use tabled::{
    builder::Builder,
    settings::{Alignment, Modify, Style as TableStyle, object::Columns},
};
use vauchi_app::notification_types::ActivityLogEntry as AppActivityEntry;
use vauchi_core::storage::ActivityLogRow;
use vauchi_core::{Contact, ContactCard, FieldType, SocialNetworkRegistry};

/// Prints a success message.
pub fn success(msg: &str) {
    println!("{}", success_line(msg));
}

/// A success message as `success` prints it.
pub fn success_line(msg: &str) -> String {
    format!("{} {}", style("✓").green().bold(), msg)
}

/// Prints an error message.
pub fn error(msg: &str) {
    eprintln!("{} {}", style("✗").red().bold(), msg);
}

/// Prints a warning message.
pub fn warning(msg: &str) {
    println!("{}", warning_line(msg));
}

/// A warning message as `warning` prints it.
pub fn warning_line(msg: &str) -> String {
    format!("{} {}", style("⚠").yellow().bold(), msg)
}

/// Prints an info message.
pub fn info(msg: &str) {
    println!("{}", info_line(msg));
}

/// An info message as `info` prints it.
pub fn info_line(msg: &str) -> String {
    format!("{} {}", style("ℹ").blue().bold(), msg)
}

/// Returns the platform-neutral icon token for a field type.
///
/// Delegates to [`FieldType::icon`] in `vauchi-core` so the CLI never
/// duplicates the `field_type → icon` switch carried by wire consumers
/// (ADR-044 Humble UI).
pub fn field_icon(field_type: FieldType) -> &'static str {
    field_type.icon()
}

/// Displays a contact card in a formatted box.
pub fn display_card(card: &ContactCard) {
    let name = card.display_name();
    let width = 50;
    let registry = SocialNetworkRegistry::with_defaults();

    println!("{}", "─".repeat(width));

    println!("  {}", style(name).bold().cyan());

    println!("{}", "─".repeat(width));

    if card.fields().is_empty() {
        println!("  {}", style("(no fields)").dim());
    } else {
        for field in card.fields() {
            let icon = field_icon(field.field_type());
            let label_style = Style::new().dim();

            if field.field_type() == FieldType::Social {
                let label_lower = field.label().to_lowercase();
                if let Some(url) = registry.profile_url(&label_lower, field.value()) {
                    println!(
                        "  {:6} {:12} {}",
                        icon,
                        label_style.apply_to(field.label()),
                        field.value()
                    );
                    println!("         {:12} {}", "", style(&url).dim().underlined());
                } else {
                    println!(
                        "  {:6} {:12} {}",
                        icon,
                        label_style.apply_to(field.label()),
                        field.value()
                    );
                }
            } else {
                println!(
                    "  {:6} {:12} {}",
                    icon,
                    label_style.apply_to(field.label()),
                    field.value()
                );
            }
        }
    }

    println!("{}", "─".repeat(width));
}

/// Displays a contact in a compact format.
pub fn display_contact_summary(contact: &Contact, index: usize) {
    let name = contact.display_name();
    let verified = if contact.is_fingerprint_verified() {
        style("✓ verified").green()
    } else {
        style("").dim()
    };

    println!("  {}. {}  {}", index, style(name).bold(), verified);
}

/// Displays a contact with full details.
pub fn display_contact_details(contact: &Contact) {
    let name = contact.display_name();
    let id = contact.id();

    println!();
    println!("  {}", style(name).bold().cyan());
    println!("  ID: {}", style(id).dim());

    if contact.is_fingerprint_verified() {
        println!("  Status: {}", style("Fingerprint verified").green());
    } else {
        println!("  Status: {}", style("Not verified").yellow());
    }

    if contact.is_recovery_trusted() {
        println!("  Recovery: {}", style("Trusted").green());
    }

    println!();

    let card = contact.card();
    if card.fields().is_empty() {
        println!("  {}", style("(no visible fields)").dim());
    } else {
        for field in card.fields() {
            let icon = field_icon(field.field_type());
            println!(
                "  {:6} {:12} {}",
                icon,
                style(field.label()).dim(),
                field.value()
            );
        }
    }

    println!();
}

/// Displays the list of available social networks.
pub fn display_social_networks(query: Option<&str>, locale: &str) {
    let registry = SocialNetworkRegistry::with_defaults();

    let networks: Vec<_> = if let Some(q) = query {
        registry.search(q)
    } else {
        registry.all()
    };

    if networks.is_empty() {
        if let Some(q) = query {
            println!(
                "{}",
                tf(
                    "cli.display.social_networks.empty.search",
                    locale,
                    &[("query", q)]
                )
            );
        } else {
            println!("{}", t("cli.display.social_networks.empty.all", locale));
        }
        return;
    }

    println!();
    println!("{}", style("Available Social Networks").bold());
    println!("{}", "─".repeat(50));
    println!();

    let mut printed = 0;
    for network in &networks {
        println!(
            "  {:16} {}",
            style(network.id()).cyan(),
            network.display_name()
        );
        println!(
            "  {:16} {}",
            "",
            style(network.profile_url_template()).dim()
        );
        printed += 1;
        if printed % 5 == 0 {
            println!();
        }
    }

    println!();
    println!("{}", "─".repeat(50));
    let cmd = style("vauchi card add social").cyan().to_string();
    let network_placeholder = style("<network>").yellow().to_string();
    let username_placeholder = style("<username>").yellow().to_string();
    println!(
        "{}",
        tf(
            "cli.display.social_networks.use",
            locale,
            &[
                ("cmd", &cmd),
                ("network", &network_placeholder),
                ("username", &username_placeholder),
            ]
        )
    );
    let example = style("vauchi card add social github octocat")
        .dim()
        .to_string();
    println!(
        "{}",
        tf(
            "cli.display.social_networks.example",
            locale,
            &[("example", &example)]
        )
    );
    println!();
}

/// Displays a list of contacts as a formatted table.
pub fn display_contacts_table(contacts: &[Contact]) {
    let mut builder = Builder::default();
    builder.push_record(["#", "Name", "ID", "Status", "Recovery"]);
    for (i, c) in contacts.iter().enumerate() {
        builder.push_record([
            (i + 1).to_string(),
            c.display_name().to_string(),
            format!("{}...", &c.id()[..8.min(c.id().len())]),
            if c.is_fingerprint_verified() {
                "✓ verified".to_string()
            } else {
                "not verified".to_string()
            },
            if c.is_recovery_trusted() {
                "★".to_string()
            } else {
                String::new()
            },
        ]);
    }

    let table = builder
        .build()
        .with(TableStyle::rounded())
        .with(Modify::new(Columns::first()).with(Alignment::right()))
        .to_string();

    println!("{}", table);
}

use vauchi_app::help::{
    HelpCategory, get_faqs_by_category, get_faqs_by_category_localized, get_faqs_localized,
    search_faqs_localized,
};
use vauchi_app::i18n::{Locale, get_string, get_string_with_args};

/// Parse locale code to Locale enum
fn parse_locale(code: &str) -> Locale {
    vauchi_app::i18n::translated_locale(code).unwrap_or(Locale::ENGLISH)
}

/// Get localized string
pub(crate) fn t(key: &str, locale: &str) -> String {
    get_string(parse_locale(locale), key)
}

/// Get localized string with named placeholders replaced.
pub(crate) fn tf(key: &str, locale: &str, args: &[(&str, &str)]) -> String {
    get_string_with_args(parse_locale(locale), key, args)
}

/// Displays FAQ items, optionally filtered by search query.
pub fn display_faqs(query: Option<&str>, locale: &str) {
    let faqs = if let Some(q) = query {
        search_faqs_localized(q, parse_locale(locale))
    } else {
        get_faqs_localized(parse_locale(locale))
    };

    if faqs.is_empty() {
        if let Some(q) = query {
            println!(
                "{}",
                tf("cli.display.faqs.empty.search", locale, &[("query", q)])
            );
        } else {
            println!("{}", t("cli.display.faqs.empty.all", locale));
        }
        return;
    }

    println!();
    let title = if let Some(q) = query {
        format!("{} ({})", t("help.faq", locale), q)
    } else {
        t("help.faq", locale)
    };
    println!("{}", style(title).bold());
    println!("{}", "─".repeat(60));
    println!();

    for faq in faqs {
        println!("{}", style(&faq.question).cyan().bold());
        for line in wrap_text(&faq.answer, 60) {
            println!("  {}", line);
        }
        println!();
    }
}

/// Displays FAQ categories.
pub fn display_faq_categories(locale: &str) {
    println!();
    println!("{}", style(t("help.faq", locale)).bold());
    println!("{}", "─".repeat(40));
    println!();

    let categories = [
        ("getting-started", HelpCategory::GettingStarted),
        ("privacy", HelpCategory::Privacy),
        ("recovery", HelpCategory::Recovery),
        ("contacts", HelpCategory::Contacts),
        ("updates", HelpCategory::Updates),
        ("features", HelpCategory::Features),
    ];

    for (id, category) in &categories {
        let faqs = get_faqs_by_category(*category);
        println!(
            "  {:16} {} ({} FAQs)",
            style(id).cyan(),
            category.display_name(),
            faqs.len()
        );
    }

    println!();
    println!("{}", "─".repeat(40));
    let help_cmd = style("vauchi faq category <name>").cyan().to_string();
    println!(
        "{}",
        tf(
            "cli.display.faq_categories.use",
            locale,
            &[("cmd", &help_cmd)]
        )
    );
    println!();
}

/// Displays FAQs for a specific category.
pub fn display_faqs_by_category(category_name: &str, locale: &str) {
    let category = HelpCategory::from_alias(category_name);

    let Some(cat) = category else {
        error(&format!("Unknown category: {}", category_name));
        info("Valid categories: getting-started, privacy, recovery, contacts, updates, features");
        return;
    };

    let faqs = get_faqs_by_category_localized(cat, parse_locale(locale));

    if faqs.is_empty() {
        println!(
            "{}",
            tf(
                "cli.display.faq_categories.empty",
                locale,
                &[("category", category_name)]
            )
        );
        return;
    }

    println!();
    println!(
        "{}: {}",
        style(t("help.faq", locale)).bold(),
        style(cat.display_name()).cyan()
    );
    println!("{}", "─".repeat(60));
    println!();

    for faq in faqs {
        println!("{}", style(&faq.question).cyan().bold());
        for line in wrap_text(&faq.answer, 60) {
            println!("  {}", line);
        }
        println!();
    }
}

/// Displays a specific FAQ by ID.
pub fn display_faq_by_id(id: &str, locale: &str) {
    use vauchi_app::help::get_faq_by_id_localized;

    match get_faq_by_id_localized(id, parse_locale(locale)) {
        Some(faq) => {
            println!();
            println!(
                "{}: {}",
                style(t("help.faq", locale)).bold(),
                style(&faq.id).dim()
            );
            println!("{}", "─".repeat(60));
            println!();
            println!("{}", style(&faq.question).cyan().bold());
            for line in wrap_text(&faq.answer, 60) {
                println!("  {}", line);
            }
            if !faq.related.is_empty() {
                println!();
                println!("  Related: {}", faq.related.join(", "));
            }
            println!();
        }
        None => {
            error(&format!("FAQ not found: {}", id));
            info("Use 'vauchi faq list' to see available FAQs");
        }
    }
}

use vauchi_core::aha_moments::AhaMoment;

/// Displays an aha moment as a highlighted info box.
pub fn display_aha_moment(moment: &AhaMoment) {
    println!();
    for line in aha_moment_lines(moment) {
        println!("{line}");
    }
    println!();
}

/// The aha moment box, one string per terminal line, each 52 columns wide.
pub(crate) fn aha_moment_lines(moment: &AhaMoment) -> Vec<String> {
    let border = "─".repeat(50);
    let mut lines = vec![style(format!("┌{}┐", border)).magenta().to_string()];
    lines.push(format!(
        "│ {} {}{}│",
        style("★").magenta().bold(),
        style(moment.title()).magenta().bold(),
        " ".repeat(50 - 3 - moment.title().len())
    ));
    lines.push(format!("│{}│", " ".repeat(50)));
    for line in wrap_text(&moment.message(), 46) {
        let padding = 48 - line.len();
        lines.push(format!("│  {}{}│", line, " ".repeat(padding)));
    }
    lines.push(style(format!("└{}┘", border)).magenta().to_string());
    lines
}

/// Displays an activity log row.
pub fn display_activity_row(row: &ActivityLogRow) {
    println!("{}", activity_row_line(row));
}

/// One activity log row as the line `vauchi activity` prints.
pub(crate) fn activity_row_line(row: &ActivityLogRow) -> String {
    let entry: Result<AppActivityEntry, _> = serde_json::from_str(&row.payload);
    let time = chrono::DateTime::from_timestamp(row.created_at as i64, 0)
        .map(|dt| dt.format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_else(|| "unknown".into());

    let icon = match row.category.as_str() {
        "emergency_alert_received" => style("🚨").red(),
        "contact_added" => style("👤").green(),
        "card_update_received" => style("📥").blue(),
        "card_update_failed" => style("⚠").yellow(),
        "own_card_updated" => style("✏").cyan(),
        "contact_removed" => style("🗑").red(),
        _ => style("•").dim(),
    };

    let title = match &entry {
        Ok(AppActivityEntry::EmergencyAlertReceived { .. }) => {
            style("EMERGENCY ALERT".to_string()).red().bold()
        }
        Ok(AppActivityEntry::ContactAdded { .. }) => {
            style("New Contact Added".to_string()).green().bold()
        }
        Ok(AppActivityEntry::CardUpdateReceived { changed_fields, .. }) => {
            if changed_fields.is_empty() {
                style("Card Update Received".to_string()).blue().bold()
            } else {
                style(format!("Card Update: {}", changed_fields.join(", ")))
                    .blue()
                    .bold()
            }
        }
        Ok(AppActivityEntry::CardUpdateFailed { reason, .. }) => {
            style(format!("Card Update Failed: {}", reason))
                .yellow()
                .bold()
        }
        Ok(AppActivityEntry::OwnCardUpdated { changed_fields }) => {
            if changed_fields.is_empty() {
                style("You Updated Your Card".to_string()).cyan().bold()
            } else {
                style(format!(
                    "You Updated Your Card: {}",
                    changed_fields.join(", ")
                ))
                .cyan()
                .bold()
            }
        }
        Ok(AppActivityEntry::ContactRemoved { .. }) => {
            style("Contact Removed".to_string()).red().bold()
        }
        _ => style(row.category.to_string()).dim().bold(),
    };

    let contact = if let Some(id) = &row.contact_id {
        format!(" for contact {}", style(&id[..8.min(id.len())]).cyan())
    } else {
        String::new()
    };

    format!("{} [{}] {}{}", icon, style(time).dim(), title, contact)
}

/// Simple text wrapping.
fn wrap_text(text: &str, max_width: usize) -> Vec<String> {
    let mut lines = Vec::new();

    for paragraph in text.lines() {
        if paragraph.is_empty() {
            lines.push(String::new());
            continue;
        }

        let words: Vec<&str> = paragraph.split_whitespace().collect();
        let mut current_line = String::new();

        for word in words {
            if current_line.is_empty() {
                current_line = word.to_string();
            } else if current_line.len() + 1 + word.len() <= max_width {
                current_line.push(' ');
                current_line.push_str(word);
            } else {
                lines.push(current_line);
                current_line = word.to_string();
            }
        }

        if !current_line.is_empty() {
            lines.push(current_line);
        }
    }

    lines
}

// INLINE_TEST_REQUIRED: Binary crate without lib.rs - tests cannot be external
#[cfg(test)]
#[path = "display_tests.rs"]
mod display_tests;

// INLINE_TEST_REQUIRED: Binary crate without lib.rs - tests cannot be external
#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    // @internal
    #[test]
    fn test_wrap_text_empty_input() {
        let result = wrap_text("", 40);
        assert!(result.is_empty());
    }

    // @internal
    #[test]
    fn test_wrap_text_single_word_fits() {
        let result = wrap_text("hello", 40);
        assert_eq!(result, vec!["hello"]);
    }

    // @internal
    #[test]
    fn test_wrap_text_wraps_at_boundary() {
        let result = wrap_text("hello world this is a test", 11);
        assert_eq!(result, vec!["hello world", "this is a", "test"]);
    }

    // @internal
    #[test]
    fn test_wrap_text_preserves_empty_lines() {
        let result = wrap_text("hello\n\nworld", 40);
        assert_eq!(result, vec!["hello", "", "world"]);
    }

    // ====================================================================
    // Property-Based Tests (CC-04)
    // ====================================================================

    proptest! {
        /// All non-empty output lines fit within max_width, except when a
        /// single word exceeds max_width (unavoidable overflow).
        // @internal
        #[test]
        fn prop_wrap_text_lines_respect_width(
            text in "[a-z ]{0,200}",
            max_width in 5usize..80,
        ) {
            let lines = wrap_text(&text, max_width);
            for line in &lines {
                // Lines with a single word may exceed max_width (expected behavior)
                let word_count = line.split_whitespace().count();
                if word_count > 1 {
                    prop_assert!(
                        line.len() <= max_width,
                        "Multi-word line '{}' exceeds max_width {}",
                        line, max_width,
                    );
                }
            }
        }

        /// All original words appear in the output in order.
        // @internal
        #[test]
        fn prop_wrap_text_preserves_words(
            text in "[a-z]{1,10}( [a-z]{1,10}){0,20}",
            max_width in 5usize..80,
        ) {
            let original_words: Vec<&str> = text.split_whitespace().collect();
            let lines = wrap_text(&text, max_width);
            let output_words: Vec<&str> = lines.iter()
                .flat_map(|l| l.split_whitespace())
                .collect();
            prop_assert_eq!(&original_words, &output_words);
        }

        /// Empty input always produces empty output.
        // @internal
        #[test]
        fn prop_wrap_text_empty_produces_empty(max_width in 1usize..100) {
            let lines = wrap_text("", max_width);
            prop_assert!(lines.is_empty());
        }

        /// Never panics on any input.
        // @internal
        #[test]
        fn prop_wrap_text_never_panics(
            text in "(.|\n){0,200}",
            max_width in 0usize..200,
        ) {
            // allow(zero_assertions): No-panic fuzz test
            let _ = wrap_text(&text, max_width);
        }
    }
}
