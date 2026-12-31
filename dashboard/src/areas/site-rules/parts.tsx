import { type FormEvent, type ReactNode, useId } from 'react'

export function Section(props: { title: string; about: string; children: ReactNode }) {
  const id = useId()
  return (
    <section aria-labelledby={id} className="flex max-w-lg flex-col items-stretch gap-3">
      <h2 id={id} className="font-medium">
        {props.title}
      </h2>
      <p className="text-muted">{props.about}</p>
      {props.children}
    </section>
  )
}

export const read = (event: FormEvent<HTMLFormElement>) => {
  event.preventDefault()
  const form = new FormData(event.currentTarget)
  return (name: string) => String(form.get(name) ?? '')
}
