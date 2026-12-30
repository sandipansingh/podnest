---
title: Contributing
description: Where the code and the plans are.
---

The code and the plans are in the [Podnest repository on GitHub](https://github.com/sandipansingh/podnest).
The server is written in Rust and the dashboard in React.

The list of features for the beta is fixed. New ideas are collected in `docs/later.md` and are not
started before the beta is out.

## This site

The site is in the `site` folder. It needs Node.js 22.

```text
cd site
npm install
npm run dev     # preview while writing
npm run check   # build and test
```

When a feature starts working, change its status in `src/data/features.json` and say in `proof` how
it was tried. The tests fail for a working label without proof.

## License

Podnest is licensed under Apache 2.0.
