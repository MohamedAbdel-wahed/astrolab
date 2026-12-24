<x-astrolab::layout title="Log entry">
    <p class="back"><a href="{{ $back }}">Back to {{ $label }}</a></p>

    @if ($entry->status === 'empty')
        <x-astrolab::head title="Log entry" />
        <section class="panel start" data-entry>
            <h2>This entry is no longer in the log</h2>
            <p>The file may have been rotated, cleared or deleted since the list was made.</p>
        </section>
    @else
        <h1 class="hidden">Log entry</h1>
        <article class="one" data-entry>
            <x-astrolab::panel :panel="$entry">
                @if ($entry->status === 'ok')
                    @php($data = $entry->data)
                    <p class="meta">
                        <span class="badge k-{{ $data['slot'] }}">{{ $data['level'] }}</span>
                        <time>{{ $data['time'] }}</time>
                        @if (($data['channel'] ?? '') !== '')
                            <span>channel {{ $data['channel'] }}</span>
                        @endif
                    </p>
                    <pre class="message" tabindex="0">{{ $data['message'] }}</pre>

                    @if ($nginx)
                        @if ($data['meaning'] ?? null)
                            <p class="meaning">{{ $data['meaning'] }}</p>
                        @endif
                        @if ($reasons !== null)
                            @if ($reasons['nginx'] !== null)
                                <h2>What nginx says went wrong</h2>
                                <x-astrolab::found :panel="$reasons['nginx']" empty="Nothing in nginx's error log about this request.">Found by time, address and path.</x-astrolab::found>
                            @endif
                            @if ($reasons['own'] !== null)
                                <h2>What Laravel logged around this moment</h2>
                                <x-astrolab::found :panel="$reasons['own']" empty="No warnings or errors.">Found by time only: one of these may belong to another request.</x-astrolab::found>
                            @endif
                            @if ($reasons['nginx'] === null)
                                <p class="note">nginx writes its own reason in its error log. To see it here, add that log under sources in config/astrolab.php.</p>
                            @endif
                        @endif
                        <h2>Request</h2>
                        <dl class="fields">
                            @foreach ($data['fields'] as $label => $value)
                                <div><dt>{{ $label }}</dt><dd>{{ $value }}</dd></div>
                            @endforeach
                        </dl>
                    @else
                        @if ($data['fields'] !== [])
                            <h2>Request</h2>
                            <dl class="fields">
                                @foreach ($data['fields'] as $label => $value)
                                    <div><dt>{{ $label }}</dt><dd>{{ $value }}</dd></div>
                                @endforeach
                            </dl>
                        @endif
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
                    @if ($around !== null && $around->status === 'ok')
                        <h2>{{ $data['tone'] === 'bad' ? 'What led up to it' : 'Around this moment' }}</h2>
                        <ol class="timeline">
                            @foreach ($around->data['rows'] as $row)
                                <li class="k-{{ $row['slot'] }}" @if ($row['here']) aria-current="true" @endif>
                                    <time title="{{ $row['full'] }}">{{ $row['clock'] }}</time>
                                    @if ($row['here'] || $row['url'] === null)<b>{{ $row['text'] }}</b>@else<a href="{{ $row['url'] }}">{{ $row['text'] }}</a>@endif
                                    <small>{{ $row['label'] }}, {{ strtolower($row['level']) }}</small>
                                </li>
                            @endforeach
                        </ol>
                        <p class="note">Every log together, by time. Other visitors' entries are among them.</p>
                    @endif
                @endif
            </x-astrolab::panel>
        </article>
    @endif
    <p class="note">Times are in {{ $timezone }}. Secrets are hidden by pattern matching; some may remain.</p>
</x-astrolab::layout>
