// Keeps the build's values, so that the test can compare them with what it sent.
const { A, B, C, D } = process.env;
require("node:fs").writeFileSync("values.json", JSON.stringify({ A, B, C, D }));
