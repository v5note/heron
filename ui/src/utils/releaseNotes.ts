/**
 * Bundles the repository's release notes markdown documents into the frontend build so users can
 * inspect the current version's release notes offline at any time.
 */

const bundledNotes = import.meta.glob<string>("@releases/*.md", {
  query: "?raw",
  import: "default",
  eager: true,
});

const byVersion = new Map<string, string>();
for (const [key, content] of Object.entries(bundledNotes)) {
  const filename = key.split("/").pop() ?? "";
  if (filename.endsWith(".md")) {
    byVersion.set(filename.slice(0, -3), content);
  }
}

export function getBundledReleaseNotes(version: string): string | null {
  const clean = version.replace(/^v/i, "").trim();
  return byVersion.get(clean) ?? null;
}
