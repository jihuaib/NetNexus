//! Legacy flat AS path options use an independent sample for the path length
//! followed by one sample for each ASN. Attribute-tree rules are handled separately.
use crate::config::{num_or, number};
use anyhow::{ensure, Context, Result};
use netnexus_bgp_codec::segment;
use serde_json::Value;

pub(super) fn generate(c: &Value, mut sample: impl FnMut() -> f64) -> Result<Vec<u32>> {
    if c["randomAsPathEnabled"] != true && c["randomAsPathEnabled"] != "true" {
        return Ok(Vec::new());
    }
    let start = number(&c["asMin"]).context("起始AS范围无效")?;
    ensure!(start > 0, "起始AS范围为 1 ~ {}", u32::MAX);
    let end = number(&c["asMax"]).context("结束AS范围无效")?;
    ensure!(end >= start, "结束AS范围为 {start} ~ {}", u32::MAX);
    let legacy = num_or(&c["asPathLength"], 1)?;
    let min = num_or(&c["asPathMinLength"], legacy)?;
    let max = num_or(&c["asPathMaxLength"], legacy)?;
    let limit = segment::MAX_ASNS as u32;
    ensure!(
        (1..=limit).contains(&min),
        "AS Path最少AS个数范围为 1 ~ {limit}"
    );
    ensure!(
        (min..=limit).contains(&max),
        "AS Path最多AS个数范围为 {min} ~ {limit}"
    );
    let mut choose = |low: u32, high: u32| {
        let ratio = sample().clamp(0.0, 1.0 - f64::EPSILON);
        low + (ratio * f64::from(high - low + 1)).floor() as u32
    };
    let length = choose(min, max);
    Ok((0..length).map(|_| choose(start, end)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn random_as_path_samples_and_invalid_ranges() -> Result<()> {
        let cfg = json!({"randomAsPathEnabled":true,"asMin":64512,"asMax":64514,"asPathMinLength":1,"asPathMaxLength":3});
        let mut samples = [0.999999, 0.0, 0.5, 0.999999].into_iter();
        assert_eq!(
            generate(&cfg, || samples.next().unwrap())?,
            [64512, 64513, 64514]
        );
        assert_eq!(samples.next(), None);
        assert!(generate(&json!({}), || panic!("disabled generator sampled"))?.is_empty());
        for (invalid, reason) in [
            (
                json!({"randomAsPathEnabled":true,"asMin":10,"asMax":9,"asPathLength":1}),
                "结束AS范围",
            ),
            (
                json!({"randomAsPathEnabled":true,"asMin":1,"asMax":10,"asPathMinLength":2,"asPathMaxLength":1}),
                "最多AS个数范围",
            ),
        ] {
            assert!(generate(&invalid, || panic!("invalid range sampled"))
                .unwrap_err()
                .to_string()
                .contains(reason));
        }
        let cfg = json!({"randomAsPathEnabled":"true","asMin":70000,"asMax":70000,"asPathLength":3,"prefix":"192.0.2.1"});
        let route = crate::route::generate(1, &cfg)?.next().unwrap()?;
        assert_eq!(route.attributes.as_path, [70000, 70000, 70000]);
        Ok(())
    }
}
