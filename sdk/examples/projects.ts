/**
 * Signs in, creates a project, lists the projects and removes it again.
 *
 *   PODNEST_URL=https://deploy.example.com PODNEST_EMAIL=you@example.com \
 *   PODNEST_PASSWORD=... npm run example
 *
 * On a new install, also set PODNEST_SETUP_TOKEN to the code in the setup link.
 */
// In your own code, import from "@podnest/sdk".
import { all, createPodnest, done, PodnestError } from "../src/index.ts";

function setting(name: string): string {
  const value = process.env[name];
  if (!value) throw new Error(`Set ${name}.`);
  return value;
}

const podnest = createPodnest({ url: setting("PODNEST_URL") });
const email = setting("PODNEST_EMAIL");
const password = setting("PODNEST_PASSWORD");

async function signIn(): Promise<void> {
  const token = process.env.PODNEST_SETUP_TOKEN;
  if (token) {
    try {
      await podnest.POST("/setup", { body: { token, email, password, name: "SDK example" } });
      return;
    } catch (error) {
      // Set up already, or the code is old: signing in says whether the password is right.
      if (!(error instanceof PodnestError && [403, 409].includes(error.status))) throw error;
    }
  }
  await podnest.POST("/sign-in", { body: { email, password } });
}

await signIn();

const { data: me } = await podnest.GET("/me");
const team = me?.teams[0];
if (!team) throw new Error("You are not in any team.");

const created = await podnest.POST("/projects", {
  body: { team_id: team.id, name: "Made with the SDK" },
});
const { id } = done(created.data);

const { data: project } = await podnest.GET("/projects/{id}", { params: { path: { id } } });
console.log(`Created the project "${project?.name}" in the team "${team.name}".`);

for await (const item of all((after) =>
  podnest.GET("/projects", { params: { query: { after } } }),
)) {
  console.log(`- ${item.name} (${item.slug})`);
}

await podnest.DELETE("/projects/{id}", { params: { path: { id } } });
console.log("Moved it to the bin.");

await podnest.POST("/sign-out");
