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
                        @if ($data['mark'] === 'again')
                            <em class="again" title="It was marked as done, and happened again after that">Came back</em>
                        @elseif ($data['mark'] === 'done')
                            <span>Marked as done</span>
                        @endif
                        <x-astrolab::tick :mark="$data['mark']" :which="$data['which']" words />
                    </p>
                    <pre class="message" tabindex="0">{{ $data['message'] }}</pre>

                    @if ($data['meaning'])
                        <p class="meaning">{{ $data['meaning'] }}</p>
                    @endif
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
                        <p class="note">Every log together, by time. Other visitors' entries are among them.@if ($around->data['failed'] !== []) Could not be read: {{ implode(', ', $around->data['failed']) }}.@endif</p>
                    @endif
                @endif
            </x-astrolab::panel>
        </article>
    @endif
    <p class="note">Times are in {{ $timezone }}. Secrets are hidden by pattern matching; some may remain.</p>
</x-astrolab::layout>
