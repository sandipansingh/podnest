/** When a plan runs. `own` is any cron text that the choices of the form cannot show. */
export type Schedule =
  | { every: 'hour'; minute: number }
  | { every: 'day'; time: string }
  | { every: 'week'; day: number; time: string }
  | { every: 'month'; day: number; time: string }
  | { every: 'own'; cron: string }

export const weekdays = [
  'Sunday',
  'Monday',
  'Tuesday',
  'Wednesday',
  'Thursday',
  'Friday',
  'Saturday',
]

const two = (number: number) => String(number).padStart(2, '0')

/** Turns the five cron fields into a choice of the form. */
export function read(cron: string): Schedule {
  const own: Schedule = { every: 'own', cron }
  const fields = /^(\d{1,2}) (\d{1,2}|\*) (\d{1,2}|\*) \* (\d|\*)$/.exec(cron)
  if (!fields) return own
  const [minute, hour, date, day] = fields
    .slice(1)
    .map((field) => (field === '*' ? undefined : Number(field)))
  if (minute === undefined || minute > 59 || (hour ?? 0) > 23) return own
  if (hour === undefined) {
    return date === undefined && day === undefined ? { every: 'hour', minute } : own
  }
  const time = `${two(hour)}:${two(minute)}`
  if (date === undefined && day === undefined) return { every: 'day', time }
  if (date === undefined && day !== undefined && day <= 7) {
    return { every: 'week', day: day % 7, time }
  }
  if (day === undefined && date !== undefined && date >= 1 && date <= 31) {
    return { every: 'month', day: date, time }
  }
  return own
}

export function write(schedule: Schedule): string {
  if (schedule.every === 'own') return schedule.cron.trim()
  if (schedule.every === 'hour') return `${schedule.minute} * * * *`
  const [hour, minute] = schedule.time.split(':').map(Number)
  const start = `${minute} ${hour}`
  if (schedule.every === 'day') return `${start} * * *`
  if (schedule.every === 'week') return `${start} * * ${schedule.day}`
  return `${start} ${schedule.day} * *`
}

export function describe(cron: string): string {
  const schedule = read(cron)
  switch (schedule.every) {
    case 'hour':
      return schedule.minute === 0 ? 'Every hour' : `Every hour, ${schedule.minute} minutes past`
    case 'day':
      return `Every day at ${schedule.time}`
    case 'week':
      return `Every ${weekdays[schedule.day]} at ${schedule.time}`
    case 'month':
      return `On day ${schedule.day} of every month at ${schedule.time}`
    case 'own':
      return `Own schedule: ${schedule.cron}`
  }
}
