# funnel-duplicate-step-two-events

The companion to `funnel-duplicate-step-one-event`. Same spec, one extra `x`.

Two distinct `x` events 30 minutes apart (within `within_seconds = 3600`) satisfy both steps:
**step 1 = 1, step 2 = 1**, conversions 1.0 throughout.

Together the two fixtures pin consume-once precisely: the rule is "each event at most once", not
"a repeated event is unsatisfiable".
