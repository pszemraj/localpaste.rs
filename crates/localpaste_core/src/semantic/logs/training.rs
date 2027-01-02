//! Structural recognition of training metrics and terminal progress meters.

/// Identify output rows composed of numeric metrics and a training counter.
///
/// Every nonempty line has a metric record, an epoch counter or a progress
/// meter. A bare epoch counter needs a substantive output line beside it.
///
/// # Returns
/// Whether the sample supplies positive evidence of a metrics or progress stream.
pub(super) fn looks_like_training_metrics(sample: &str) -> bool {
    if crate::semantic::formats::json_container(sample).is_some() {
        return false;
    }
    let mut any = false;
    for line in sample
        .split(['\n', '\r'])
        .map(str::trim)
        .filter(|line| !line.is_empty())
    {
        let line = super::strip_rank_prefix(line);
        if metric_record(line)
            || epoch_meter_record(line)
            || tqdm_record(line)
            || batch_meter_record(line)
        {
            any = true;
        } else if !line
            .split_once(char::is_whitespace)
            .is_some_and(|(name, number)| {
                name.eq_ignore_ascii_case("epoch") && progress_fraction(number.trim())
            })
        {
            return false;
        }
    }
    any
}

/// Match named numeric fields in a Trainer dictionary or a delimited progress row.
fn metric_record(line: &str) -> bool {
    let fields = line
        .strip_prefix('{')
        .and_then(|line| line.strip_suffix('}'))
        .unwrap_or(line);
    let heading = progress_heading(fields);
    let mut counter = heading.is_some();
    let fields = heading.unwrap_or(fields);
    let mut reported_metric = false;
    for group in fields
        .split(['|', ','])
        .flat_map(|group| group.split(" - "))
    {
        let mut words = group.split_whitespace().peekable();
        if words.peek().is_none() {
            return false;
        }
        while let Some(word) = words.next() {
            // A name and its value can occupy one, two or three tokens.
            // Consume the entire record so a sentence after a number fails.
            let (name, value) = match word.split_once([':', '=']) {
                Some((name, "")) => (name, words.next()),
                Some((name, value)) => (name, Some(value)),
                None => {
                    words.next_if(|token| matches!(*token, ":" | "="));
                    (word, words.next())
                }
            };
            let Some(name) = value.and_then(|value| numeric_field(name, value)) else {
                return false;
            };
            counter |= counter_name(name);
            reported_metric |= training_metric(name);
        }
    }
    counter && reported_metric
}

/// Extract the metric fields after `Step 400/1000:` or `[Epoch 2/5]`.
fn progress_heading(line: &str) -> Option<&str> {
    let (heading, fields) = line
        .strip_prefix('[')
        .and_then(|line| line.split_once(']'))
        .or_else(|| line.split_once(':'))?;
    let (name, value) = heading.split_once(char::is_whitespace)?;
    (counter_name(name) && (value.trim().parse::<u64>().is_ok() || progress_fraction(value.trim())))
        .then(|| fields.trim_start())
}

/// Match names that report a training step or epoch index.
fn counter_name(name: &str) -> bool {
    ["step", "epoch", "global_step", "iteration", "iter"]
        .iter()
        .any(|counter| name.eq_ignore_ascii_case(counter))
}

/// Parse one labeled scalar or progress fraction.
fn named_metric_name(field: &str) -> Option<&str> {
    let field = field.trim();
    let (name, value) = field
        .split_once([':', '='])
        .or_else(|| field.split_once(char::is_whitespace))?;
    numeric_field(name, value)
}

/// Return a field's unquoted name only for a complete numeric value.
fn numeric_field<'a>(name: &'a str, value: &str) -> Option<&'a str> {
    let name = name.trim().trim_matches(['"', '\'']);
    let value = value.trim().trim_matches(['[', ']']);
    (metric_name(name) && (metric_number(value) || progress_fraction(value))).then_some(name)
}

/// Match a tqdm meter with a percentage, completed/total count and elapsed time.
fn tqdm_record(line: &str) -> bool {
    let Some((before, bar_and_tail)) = line.split_once("%|") else {
        return false;
    };
    let Some((_, tail)) = bar_and_tail.rsplit_once('|') else {
        return false;
    };
    let Some((progress, timing)) = tail.trim_start().split_once('[') else {
        return false;
    };
    before
        .split_whitespace()
        .next_back()
        .is_some_and(progress_percent)
        && progress_fraction(progress.trim())
        && timing.ends_with(']')
        && timing
            .split_once(':')
            .is_some_and(|(minutes, _)| minutes.parse::<u64>().is_ok())
}

/// Match Keras batch meters such as `32/32 … 24ms/step - loss: 0.4`.
fn batch_meter_record(line: &str) -> bool {
    let mut fields = line.split(" - ");
    let Some(progress) = fields.next() else {
        return false;
    };
    if !progress
        .split_whitespace()
        .next()
        .is_some_and(progress_fraction)
    {
        return false;
    }
    let mut reported_metric = false;
    let valid = fields.all(|field| {
        if field.ends_with("/step")
            && field
                .split_whitespace()
                .next()
                .is_some_and(|word| word.chars().next().is_some_and(|ch| ch.is_ascii_digit()))
        {
            return true;
        }
        let Some(name) = named_metric_name(field) else {
            return false;
        };
        reported_metric |= training_metric(name);
        true
    });
    valid && reported_metric
}

/// Match PyTorch-style epoch and progress counters followed by running meters.
fn epoch_meter_record(line: &str) -> bool {
    let Some(rest) = line
        .strip_prefix("Train ")
        .unwrap_or(line)
        .strip_prefix("Epoch:")
    else {
        return false;
    };
    let rest = rest.trim_start();
    let Some((epoch, rest)) = meter_brackets(rest).or_else(|| rest.split_once(char::is_whitespace))
    else {
        return false;
    };
    let Some((progress, rest)) = meter_brackets(rest.trim_start()) else {
        return false;
    };
    let progress = progress.trim();
    let count = match progress.split_once('(') {
        Some((count, percent)) if percent.strip_suffix("%)").is_some_and(progress_percent) => {
            count.trim()
        }
        _ => progress,
    };
    if epoch.trim().parse::<u64>().is_err() || !progress_fraction(count) {
        return false;
    }
    let mut fields = rest.split_whitespace().peekable();
    let mut reported_metric = false;
    while let Some(name) = fields.next() {
        let name = name.strip_suffix(':').unwrap_or(name);
        if !metric_name(name) || !fields.next().is_some_and(metric_number) {
            return false;
        }
        if fields
            .peek()
            .is_some_and(|average| average.starts_with('('))
        {
            let valid_average = fields.next().is_some_and(|average| {
                average
                    .strip_prefix('(')
                    .and_then(|average| average.strip_suffix(')'))
                    .is_some_and(metric_number)
            });
            if !valid_average {
                return false;
            }
        }
        reported_metric |= training_metric(name);
    }
    reported_metric
}

/// Split the next bracketed part of a running meter from the rest of the line.
fn meter_brackets(field: &str) -> Option<(&str, &str)> {
    field.strip_prefix('[')?.split_once(']')
}

/// Match an identifier suitable for a named numeric field.
fn metric_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'_' | b'/' | b'-' | b'@'))
}

/// Match a numeric metric, including NaN and infinity reports on divergence.
fn metric_number(value: &str) -> bool {
    value
        .strip_suffix('%')
        .unwrap_or(value)
        .parse::<f64>()
        .is_ok()
}

/// A completed percentage on a progress meter, excluding the percent sign.
fn progress_percent(value: &str) -> bool {
    value
        .parse::<f64>()
        .is_ok_and(|n| (0.0..=100.0).contains(&n))
}

/// Match a numeric current/total progress counter.
fn progress_fraction(value: &str) -> bool {
    value
        .split_once('/')
        .is_some_and(|(a, b)| a.trim().parse::<u64>().is_ok() && b.trim().parse::<u64>().is_ok())
}

/// Distinguish training metrics from generic counters or timing fields.
fn training_metric(name: &str) -> bool {
    let name = name.rsplit('/').next().unwrap_or(name);
    let name = name.to_ascii_lowercase();
    matches!(
        name.as_str(),
        "loss" | "lr" | "learning_rate" | "acc" | "accuracy" | "grad_norm" | "perplexity"
    ) || name.ends_with("_loss")
        || name.ends_with("_accuracy")
        || name.ends_with("_perplexity")
        || name
            .strip_prefix("acc@")
            .is_some_and(|k| k.parse::<u64>().is_ok())
}
