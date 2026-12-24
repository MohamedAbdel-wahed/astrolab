@props(['title', 'range' => null, 'keep' => []])
<div class="head">
    <h1>{{ $title }}</h1>
    {{ $slot }}
    @if ($range)
        <nav class="ranges" aria-label="Time range">
            @foreach (\Astrolab\Dashboard\Range::OPTIONS as $key => $label)
                <a href="?{{ http_build_query(['range' => $key] + $keep) }}" @if ($range->key === $key) aria-current="true" @endif><span class="long">{{ $label }}</span><span class="short" aria-hidden="true">{{ $key }}</span></a>
            @endforeach
        </nav>
    @endif
</div>
