# Reminder settings: decisions needed

This page asks you nineteen questions, each written in a different place, so that you can see how answering feels in all of them. Three are marked **Needed**; the others may be left open.

## The basics

- Which colour should the button be? <!-- ua:D-01 select:Red,Green,Blue default:Blue -->
- Reminders go to everyone who can write in a project.
    - How often should a reminder go out? <!-- ua:D-02 select:Weekly,Monthly,Never required -->
    - A person can always turn theirs off.

People have asked for reminders on their phones as well. Doing so means one more
service to run and to pay for. Should we build phone reminders now? <!-- ua:D-03 yesno required -->

### Should the old settings page stay for a month? <!-- ua:D-04 yesno default:yes -->

It costs nothing to keep, but two pages may confuse people.

> A tester wrote: "I never know who a reminder is from."
> What name should reminders be sent under? <!-- ua:D-05 -->

> [!note] About storage
> How many days should sent reminders be kept? <!-- ua:D-06 type:number default:30 -->

## Questions in tables

| Part | Question |
| --- | --- |
| Sound | Which sound should a reminder make? <!-- ua:D-07 select:None,Soft,Loud default:Soft --> |
| Badge | Where should the count be shown? <!-- ua:D-08 select:"On the icon","In the menu",Nowhere --> |

| Decision | Our suggestion | Your answer |
| --- | --- | --- |
| Time of day for reminders | 09:00, as most people start then | <!-- ua:D-09 default:"09:00" --> |

Two questions in one row, each in its own cell:

| On phones | On computers |
| --- | --- |
| Should a phone make a sound? <!-- ua:D-10 yesno --> | Should a computer make a sound? <!-- ua:D-11 yesno --> |

Two answer columns, where the question is the row and the column's heading:

| Who | Gets reminders | How often |
| --- | --- | --- |
| Writers | <!-- ua:D-12 yesno default:yes --> | <!-- ua:D-13 select:Daily,Weekly default:Weekly --> |

## Two questions in one line

Which font should reminders use? <!-- ua:D-14 select:"The page's own","A serif, for reading" --> And which size, in pixels? <!-- ua:D-15 type:number default:16 -->

## A question longer than one paragraph

<!-- ua:D-16 select:"The short one","The long one" default:"The short one" -->
Which text should a reminder have? Two are ready:

1. **The short one:** "JD-12 waits for you."
2. **The long one:** "JD-12 has waited for your answer since Monday. Open it to answer."

The long one does not fit on a small phone's lock screen. <!-- /ua:D-16 -->

## A few more

<!-- ua:D-17 yesno --> Should a reminder repeat when nobody has read it?

The link to the guide is [the help page](https://example.org/help). Which address should it have, **exactly** as written? <!-- ua:D-18 select-strict:/help,/guide,/docs required -->

What have we forgotten? Write as much as you like. <!-- ua:D-19 -->

## What a mistake looks like

An agent will sometimes write a marker wrongly. Nothing is lost: the page says what is wrong.

- A choice with a space and no quotes: which place? <!-- ua:M-01 select:On the icon,Nowhere -->
- Choices with a bar between them: which size? <!-- ua:M-02 select:Small|Large -->
- A word JoeDocs does not know: which day? <!-- ua:M-03 dropdown:Monday,Friday -->
- An ID that is used already: which month? <!-- ua:D-01 -->
- A needed question with a default: which year? <!-- ua:M-04 required default:2027 -->

<!-- ua:M-05 yesno -->

A marker in a code block is an example, not a question:

```markdown
Which colour? <!-- ua:D-01 select:Red,Green,Blue -->
```
