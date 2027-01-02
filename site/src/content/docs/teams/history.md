---
title: History and undo
description: See every change, and take it back.
sidebar:
  order: 7
---

Every change is checked and recorded. Open **Settings**, then **History**, to search it by name, email or value, and to
export it for a spreadsheet or a program. The history is kept for good, unless you choose
a time.

After many changes, Podnest offers **Undo**. You can also undo from a change in the history, or with
`podnest undo <id>`. Some changes cannot be taken back, such as a new password.

From version 0.1.5-preview.11, undoing from the history first shows what it would cost, because taking
a change back can also delete something.

Deleted apps, projects and databases wait 7 days in the **Bin**, where you can restore them.

The first team can choose **Check the history** to look for changed or missing records.

## Keep it for a limited time

From version 0.1.5-preview.13, the Owner of the first team can choose how long the history is kept: 90 days, 180 days,
a year or two years. The choice is at the end of the **History** page and counts for all teams.

The first old records are deleted 7 days after the choice. Until then you can take it back. After that they are gone
for good, and a change that is gone from the history can no longer be undone.

Podnest writes a record about each time it deletes old ones. So **Check the history** still shows if anybody else
removed or changed a record.
