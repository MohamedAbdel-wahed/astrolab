@props(['bars', 'link' => null])
<ul class="bars">
    @foreach ($bars as $bar)
        <li>
            <span class="name" title="{{ $bar['name'] }}">
                @if ($link)
                    <a href="{{ $link($bar['name']) }}">{{ $bar['name'] }}</a>
                @else
                    {{ $bar['name'] }}
                @endif
            </span>
            <span class="value">{{ $bar['text'] }}</span>
            <svg class="bar" aria-hidden="true"><rect width="{{ $bar['width'] }}%" height="100%" rx="3"/></svg>
            @isset ($bar['last'])
                <span class="aside">last one {{ $bar['last'] }}</span>
            @endisset
        </li>
    @endforeach
</ul>
