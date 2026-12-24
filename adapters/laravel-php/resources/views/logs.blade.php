<x-astrolab::layout :title="$label" :live="$live" wide>
    @if ($source === null)
        <x-astrolab::head title="Logs" />
        <section class="panel start">
            <h2>No log sources</h2>
            <p>Add one under sources in config/astrolab.php, then run:</p>
            <pre>php artisan astrolab:install --engine-config</pre>
        </section>
    @else
        @php
            $here = static fn (array $params): string => route('astrolab.logs', ['source' => $source] + $params, false);
            $kept = array_diff_key($filter->params(), ['range' => 1, 'from' => 1, 'to' => 1]);
            $plain = $here(['range' => $filter->range->key] + ($filter->grouped ? ['view' => 'groups'] : []));
        @endphp
        <x-astrolab::head :title="$label" :sub="$files" :range="$filter->range" :keep="$kept">
            @if ($live)
                <button type="button" class="live" data-live-toggle hidden>Pause updates</button>
            @endif
        </x-astrolab::head>

        <form class="filters" method="get" action="{{ $here([]) }}" role="search" aria-label="Filter entries" data-filters>
            <input type="hidden" name="range" value="{{ $filter->range->key }}">
            @foreach (['from' => $filter->from, 'to' => $filter->to, 'view' => $filter->grouped ? 'groups' : null] as $name => $value)
                @if ($value !== null)
                    <input type="hidden" name="{{ $name }}" value="{{ $value }}">
                @endif
            @endforeach
            <div class="find">
                <label class="search"><span class="hidden">Search</span><x-astrolab::icon name="search" /><input type="search" name="q" value="{{ $filter->search }}" maxlength="200" placeholder="{{ $nginx ? 'Search requests' : 'Search messages and details' }}"></label>
                @if ($nginx)
                    <label class="field">Path contains <input type="text" name="path" value="{{ $filter->path }}" maxlength="512"></label>
                    <label class="field">Slower than, seconds <input type="number" name="slow" value="{{ $filter->slow }}" min="0" step="0.001"></label>
                @endif
                <button type="submit">Search</button>
            </div>
            <fieldset class="pills">
                <legend class="hidden">{{ $nginx ? 'Status' : 'Level' }}</legend>
                @if ($nginx)
                    <label class="pill"><input type="radio" name="status" value="" @checked($filter->status === null)><span>Any status</span></label>
                @endif
                @foreach ($choices as $choice)
                    <label class="pill k-{{ $choice['slot'] }}"><input type="{{ $nginx ? 'radio' : 'checkbox' }}" name="{{ $nginx ? 'status' : 'level[]' }}" value="{{ $choice['name'] }}" @checked($choice['on'])><span><i aria-hidden="true"></i>{{ $nginx ? $choice['name'] : ucfirst($choice['name']) }}@if ($choice['count'] !== null) <b data-count="{{ $choice['name'] }}">{{ $choice['count'] }}</b>@endif</span></label>
                @endforeach
                @if ($filter->from !== null)
                    <a class="chip" href="{{ $here(array_diff_key($filter->params(), ['from' => 1, 'to' => 1])) }}">{{ \Astrolab\Dashboard\Format::time($filter->from, $timezone, 'j M, H:i') }} to {{ \Astrolab\Dashboard\Format::time($filter->to, $timezone, 'j M, H:i') }}<span aria-hidden="true">×</span><span class="hidden">Show the whole range</span></a>
                @endif
                @if ($filter->narrows())
                    <a class="clear" href="{{ $plain }}">Clear filters</a>
                @endif
            </fieldset>
        </form>

        <div class="split" data-split>
            <div class="stream" data-live-part>
                <x-astrolab::panel :panel="$chart" class="histogram" :title="$nginx ? 'Requests by status' : 'Entries by level'">
                    <x-astrolab::result :data="$chart->data" quiet />
                </x-astrolab::panel>

                <nav class="tabs" aria-label="How to show the entries">
                    <a href="{{ $here(array_diff_key($filter->params(), ['view' => 1])) }}" @if (! $filter->grouped) aria-current="page" @endif>Newest first</a>
                    <a href="{{ $here(['view' => 'groups'] + $filter->params()) }}" @if ($filter->grouped) aria-current="page" @endif>Repeated</a>
                </nav>

                <x-astrolab::panel :panel="$list" class="log">
                    @if ($list->status === 'ok')
                        @php($rows = $list->data[$filter->grouped ? 'groups' : 'entries'])
                        @if ($rows !== [])
                            <ul class="entries">
                                @foreach ($rows as $row)
                                    <li>
                                        <x-astrolab::entry :row="$row" :grouped="$filter->grouped" />
                                    </li>
                                @endforeach
                            </ul>
                        @endif

                        @if (! $list->data['complete'] && $rows === [])
                            <p class="empty">Nothing found back to {{ $list->data['reached'] ?: 'here' }}.
                                @if (! $filter->grouped && $list->data['older'])
                                    <a href="{{ $list->data['older'] }}">Keep looking</a>
                                @endif
                            </p>
                        @elseif (! $filter->grouped && $list->data['older'])
                            <p class="older"><a href="{{ $list->data['older'] }}">Older entries</a></p>
                        @elseif ($rows === [])
                            <p class="empty">No entries {{ $filter->narrows() ? 'match these filters' : 'in this time range' }}.</p>
                        @endif
                        @if ($filter->grouped && ! $list->data['complete'] && $rows !== [])
                            <p class="note">Counted back to {{ $list->data['reached'] }} only. Choose a shorter range to count all of it.</p>
                        @endif
                        @if ($list->data['unreadable'])
                            <p class="note">{{ $list->data['unreadable'] }} lines belong to no entry and are not shown.</p>
                        @endif
                    @endif
                </x-astrolab::panel>

                @if ($slowest)
                    <x-astrolab::panel :panel="$slowest" title="Slowest pages">
                        <x-astrolab::result :data="$slowest->data" />
                    </x-astrolab::panel>
                @endif
                <p class="note">Times are in {{ $timezone }}. Secrets are hidden by pattern matching; some may remain.</p>
            </div>
            {{-- Filled by the script when an entry is opened; without it the entry is a page of its own. --}}
            <aside class="reader" data-reader aria-label="Log entry" tabindex="-1" hidden></aside>
        </div>
    @endif
</x-astrolab::layout>
