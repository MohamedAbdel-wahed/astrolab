@props(['pages'])
@if ($pages !== [])
    <nav class="pages" aria-label="Pages">
        <p>{{ $pages['says'] }}</p>
        <ul>
            @if ($pages['previous'])
                <li><a href="{{ $pages['previous'] }}" rel="prev" aria-label="Previous page"><x-astrolab::icon name="previous" /></a></li>
            @endif
            @foreach ($pages['numbers'] as $number)
                @if ($number === null)
                    <li class="gap" aria-hidden="true">…</li>
                @else
                    <li @class(['far' => $number['far']])><a href="{{ $number['url'] }}" aria-label="Page {{ $number['page'] }}" @if ($number['on']) aria-current="page" @endif>{{ \Astrolab\Dashboard\Format::number($number['page']) }}</a></li>
                @endif
            @endforeach
            @if ($pages['next'])
                <li><a href="{{ $pages['next'] }}" rel="next" aria-label="Next page"><x-astrolab::icon name="next" /></a></li>
            @endif
        </ul>
    </nav>
@endif
