<x-astrolab::layout title="Log entry">
    <p class="back"><a href="{{ $back }}">Back to {{ \Astrolab\Dashboard\Format::label($source) }}</a></p>
    <x-astrolab::head title="Log entry" />

    @if ($entry->status === 'empty')
        <section class="panel start">
            <h2>This entry is no longer in the log</h2>
            <p>The file may have been rotated, cleared or deleted since the list was made.</p>
        </section>
    @else
        <x-astrolab::panel :panel="$entry">
            @if ($entry->status === 'ok')
                @php($data = $entry->data)
                <p class="meta">
                    <span class="level {{ $data['tone'] }}">{{ $data['level'] }}</span>
                    <time>{{ $data['time'] }}</time>
                    @if (($data['channel'] ?? '') !== '')
                        <span>channel {{ $data['channel'] }}</span>
                    @endif
                </p>
                <pre class="message" tabindex="0">{{ $data['message'] }}</pre>

                @if ($nginx)
                    <dl class="fields">
                        @foreach ($data['fields'] as $label => $value)
                            <div><dt>{{ $label }}</dt><dd>{{ $value }}</dd></div>
                        @endforeach
                    </dl>
                @else
                    @if ($data['exception'])
                        <h2>Exception</h2>
                        <p class="exception"><strong>{{ $data['exception']['class'] }}</strong> {{ $data['exception']['message'] }}@if ($data['exception']['code'] !== '') (code {{ $data['exception']['code'] }})@endif</p>
                        @if ($data['exception']['where'] !== '')
                            <p class="exception"><code>{{ $data['exception']['where'] }}</code></p>
                        @endif
                    @endif
                    @if ($data['context'] !== null)
                        <h2>Details</h2>
                        <pre class="wrapped" tabindex="0">{{ $data['context'] }}</pre>
                    @endif
                    @if ($data['trace'] !== [])
                        <h2>Stack trace</h2>
                        <div class="trace">
                            @foreach ($data['trace'] as $run)
                                @if ($run['vendor'] && count($run['lines']) > 1)
                                    <details>
                                        <summary>{{ count($run['lines']) }} framework lines</summary>
                                        @foreach ($run['lines'] as $line)
                                            <div class="vendor">{{ $line }}</div>
                                        @endforeach
                                    </details>
                                @else
                                    @foreach ($run['lines'] as $line)
                                        <div @class(['vendor' => $run['vendor']])>{{ $line }}</div>
                                    @endforeach
                                @endif
                            @endforeach
                        </div>
                    @endif
                @endif
            @endif
        </x-astrolab::panel>
    @endif
    <p class="note">Times are in {{ $timezone }}. Secrets are hidden by pattern matching; some may remain.</p>
</x-astrolab::layout>
