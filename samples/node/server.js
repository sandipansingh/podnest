import { createServer } from "node:http";

const port = process.env.PORT || 8080;

const server = createServer((request, response) => {
  response.setHeader("Content-Type", "text/plain; charset=utf-8");
  response.end("Hello from Podnest: Node\n");
});

server.listen(port, "0.0.0.0", () => console.log(`Listening on port ${port}`));

// Finish open requests before stopping.
process.on("SIGTERM", () => server.close(() => process.exit(0)));
