// What mek (tinkworks/mek) checks on a pull request to tinkworks/nagz, beside .github/workflows/ci.yml.
// Shadow only: mek posts these checks and nothing requires them; ci.yml's checks stay the required
// ones until mek can run the jobs that need a machine (tinkworks/mek#49, #50).
//
// Only the functions that need no machine are here: nothing builds and no script runs.
// Each runs on every pull request, as ci.yml's jobs do: ci.yml picks no jobs by path, so there are no
// paths to copy here. The rule `mek-every-change` in repo-rules.toml keeps it so.

await Promise.all([
  // Compiles nothing.
  repoRules(),
  // The warnings of ci.yml's step `lock-rules`.
  lockRules({ warn: ["duplicate", "source"] }),
  // The nagz that mek's Cargo.toml pins, not this repository's. Advisory, so that its findings show and `mek`
  // stays green: on 2026-12-25 that was 06c7d635, which has a finding on main that today's nagz doesn't (#44), and
  // mek counts as not checked the `include!` of a computed path in tests/doc-links-workspace/links/src/lib.rs.
  nagz({ advisory: true }),
]);
