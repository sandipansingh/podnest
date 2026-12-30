const { readFileSync } = require("node:fs");
require("node:http")
  .createServer((_, answer) => answer.end("hello " + readFileSync("values.json", "utf8")))
  .listen(process.env.PORT);
