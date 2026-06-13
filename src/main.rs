use amazon_pay_cc_parser::parser;
use anyhow::{Context, Result};
use clap::Parser;
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "amazon-pay-cc-parser")]
#[command(
    about = "Parse Amazon Pay ICICI Credit Card PDF statements and export transactions to CSV"
)]
struct Cli {
    #[arg(short, long, default_value = "pay.pdf")]
    input: PathBuf,

    #[arg(short, long, default_value = "transactions.csv")]
    output: PathBuf,

    #[arg(long)]
    dump_text: bool,
}

fn extract_pdf_text(path: &PathBuf) -> Result<String> {
    let bytes = std::fs::read(path)
        .with_context(|| format!("Failed to read PDF file: {}", path.display()))?;
    amazon_pay_cc_parser::extract_text_from_pdf_bytes(&bytes)
        .map_err(|e| anyhow::anyhow!("Failed to extract text from PDF: {e}"))
}

fn find_spends_section(text: &str) -> Option<&str> {
    let start = text.find("SPENDS OVERVIEW").unwrap_or(0);
    let section = &text[start..];
    let end = section
        .find("MOST IMPORTANT TERMS")
        .unwrap_or(section.len());
    Some(&section[..end])
}

fn write_csv(transactions: &[parser::Transaction], path: &PathBuf) -> Result<()> {
    let mut wtr = csv::Writer::from_path(path)
        .with_context(|| format!("Failed to create CSV file: {}", path.display()))?;
    wtr.write_record([
        "Date",
        "Description",
        "Reference",
        "Amount",
        "Reward Points",
    ])
    .context("Failed to write CSV header")?;
    for t in transactions {
        let signed_amount = if t.is_credit { t.amount } else { -t.amount };
        wtr.write_record([
            &t.date,
            &t.description,
            &t.reference,
            &signed_amount.to_string(),
            &t.reward_points.to_string(),
        ])
        .context("Failed to write CSV record")?;
    }
    wtr.flush().context("Failed to flush CSV")?;
    Ok(())
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let text = extract_pdf_text(&cli.input)?;
    if cli.dump_text {
        println!("{}", text);
        return Ok(());
    }
    let section =
        find_spends_section(&text).context("Could not find 'SPENDS OVERVIEW' section in PDF")?;
    let transactions = parser::parse_transactions(section);
    write_csv(&transactions, &cli.output)?;
    println!(
        "Extracted {} transactions to {}",
        transactions.len(),
        cli.output.display()
    );
    Ok(())
}
