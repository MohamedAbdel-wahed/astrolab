{{-- Marks a problem as done, or takes the mark away. The form is in the layout, as this may stand inside another one. --}}
@props(['mark', 'which', 'words' => false])
@if ($mark !== null && request()->hasSession())
    @php($label = $mark === 'done' ? 'Mark as not done' : 'Mark as done')
    <button type="submit" form="astrolab-done" name="{{ $mark === 'done' ? 'undo' : 'done' }}" value="{{ $which }}" {{ $attributes->class(['tick', 'on' => $mark === 'done', 'words' => $words]) }} @unless ($words) title="{{ $label }}" aria-label="{{ $label }}" @endunless><x-astrolab::icon name="done" />@if ($words){{ $label }}@endif</button>
@endif
