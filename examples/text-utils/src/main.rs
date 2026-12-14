use std::collections::HashSet;
fn main() -> std::io::Result<()> {
    modleaf_sdk::serve(include_str!("../modleaf.json"), |action, input| {
        let mut seen = HashSet::new();
        let mut blank = true;
        let lines: Vec<_> = input
            .lines()
            .map(str::trim_end)
            .filter(|line| match action {
                "unique" => seen.insert(*line),
                _ => {
                    let keep = !line.is_empty() || !blank;
                    blank = line.is_empty();
                    keep
                }
            })
            .collect();
        Ok(lines.join("\n").trim_end().to_owned())
    })
}
