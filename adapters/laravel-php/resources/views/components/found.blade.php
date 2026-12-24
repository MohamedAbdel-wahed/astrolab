{{-- Entries of other logs on the page of one entry. The slot says how they were found. --}}
@props(['panel', 'empty'])
@if ($panel->status === 'ok')
    <ul class="entries">
        @foreach ($panel->data['entries'] as $row)
            <li><x-astrolab::entry :row="$row" /></li>
        @endforeach
    </ul>
    <p class="note">{{ $slot }}</p>
@else
    <p class="empty">{{ $panel->status === 'error' ? $panel->title.'. '.$panel->hint : $empty }}</p>
@endif
