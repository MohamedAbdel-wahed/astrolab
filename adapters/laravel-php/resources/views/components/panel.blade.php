@props(['panel', 'title' => null, 'empty' => 'Nothing in this time range.'])
<section {{ $attributes->class('panel') }}>
    @if ($title)
        <h2>{{ $title }}</h2>
    @endif
    @if ($panel->status === 'error')
        <div class="problem" role="alert">
            <strong>{{ $panel->title }}</strong>
            <p>{{ $panel->hint }}</p>
            <code>{{ $panel->code }}</code>
            @if ($panel->detail)
                <pre>{{ $panel->detail }}</pre>
            @endif
        </div>
    @elseif ($panel->status === 'empty')
        <p class="empty">{{ $empty }}</p>
    @else
        {{ $slot }}
    @endif
</section>
