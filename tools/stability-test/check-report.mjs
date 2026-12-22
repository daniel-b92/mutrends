// Checks a report of collect.sh and prints its metadata as JSON.
//
// usage: node check-report.mjs REPORT SHA DURATION_S CONCURRENCY TOOLS_DIR
//
// Fails if the report could not be compared with the reports of other commits: a path that is
// absolute or outside the mutate scope, or no mutants at all.
import fs from "node:fs";
import path from "node:path";

const [reportFile, sha, duration, concurrency, tools] = process.argv.slice(2);
const report = JSON.parse(fs.readFileSync(reportFile, "utf8"));
const version = (pkg) =>
    JSON.parse(fs.readFileSync(path.join(tools, "node_modules", pkg, "package.json"), "utf8"))
        .version;

// Keep in sync with `mutate` in stryker.config.json.
const roots = ["shared/", "server/src/", "client/src/"];
const problems = [];
const statuses = {};
let mutants = 0;
for (const [file, result] of Object.entries(report.files ?? {})) {
    if (path.isAbsolute(file) || file.includes("\\") || file.startsWith(".")) {
        problems.push(`not relative to the repository root: ${file}`);
    } else if (!roots.some((root) => file.startsWith(root))) {
        problems.push(`outside the mutate scope: ${file}`);
    }
    for (const mutant of result.mutants) {
        mutants++;
        statuses[mutant.status] = (statuses[mutant.status] ?? 0) + 1;
    }
}
if (mutants === 0) problems.push("no mutants");
if (problems.length > 0) {
    console.error(`${reportFile}:\n  ${problems.slice(0, 20).join("\n  ")}`);
    process.exit(1);
}

console.log(
    JSON.stringify(
        {
            commit: sha,
            schemaVersion: report.schemaVersion,
            stryker: version("@stryker-mutator/core"),
            typescript: version("typescript"),
            durationSeconds: Number(duration),
            concurrency: Number(concurrency),
            files: Object.keys(report.files).length,
            mutants,
            // Every mutant survives with the no-op test command; the statuses don't matter for
            // the fingerprints, they are only listed to spot a run that went wrong.
            statuses,
        },
        null,
        2,
    ),
);
