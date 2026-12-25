use anyhow::Result;

use crate::args::SkillsTargetArgs;
use crate::skills;

pub fn run(args: SkillsTargetArgs) -> Result<()> {
    let targets = args.target.resolve();
    let report = skills::install_or_sync("install", &targets, &args.root_overrides())?;
    skills::print_report(&report, args.json)
}
