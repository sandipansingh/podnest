# Sample apps

One small app for each kind of project Podnest must deploy with no settings changed. Each one listens
on `0.0.0.0` at `PORT`, and on 8080 when `PORT` is not set. Its page says "Hello from Podnest".

| Folder | Prepare | Start |
|---|---|---|
| `nextjs` | `npm ci && npm run build` | `npm start` |
| `vite` | `npm ci && npm run build` | `npm run preview` |
| `node` | nothing | `npm start` |
| `python` | nothing | `python3 main.py` |
| `go` | `go build -o app .` | `./app` |
| `php` | nothing | `php -S 0.0.0.0:$PORT index.php` |
| `dockerfile` | `docker build -t sample .` | `docker run -e PORT=8080 -p 8080:8080 sample` |

Next.js is the exception: `next start` uses port 3000 when `PORT` is not set.

Check that all of them run and answer:

```sh
python3 samples/check.py           # all
python3 samples/check.py node go   # some
```
