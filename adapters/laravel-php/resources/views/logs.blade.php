<x-astrolab::layout title="Logs" :live="$live">
    @if ($source === null)
        <x-astrolab::head title="Logs" />
        <section class="panel start">
            <h2>No log sources</h2>
            <p>Add one under sources in config/astrolab.php, then run:</p>
            <pre>php artisan astrolab:install --engine-config</pre>
        </section>
    @else
        @php
            $here = static fn (array $params, ?string $name = null): string => route('astrolab.logs', ['source' => $name ?? $source] + $params, false);
            $kept = array_diff_key($filter->params(), ['range' => 1, 'from' => 1, 'to' => 1]);
        @endphp
        <x-astrolab::head title="Logs" :range="$filter->range" :keep="$kept">
            @if ($live)
                <button type="button" class="live" data-live-toggle hidden>Pause updates</button>
            @endif
        </x-astrolab::head>

        @if (count($sources) > 1)
            <nav class="tabs" aria-label="Log sources">
                @foreach ($sources as $name)
                    <a href="{{ $here(['range' => $filter->range->key] + ($filter->grouped ? ['view' => 'groups'] : []), $name) }}" @if ($name === $source) aria-current="page" @endif>{{ \Astrolab\Dashboard\Format::label($name) }}</a>
                @endforeach
            </nav>
        @endif

        <form class="filters" method="get" action="{{ $here([]) }}" role="search" aria-label="Filter entries">
            <input type="hidden" name="range" value="{{ $filter->range->key }}">
            @foreach (['from' => $filter->from, 'to' => $filter->to, 'view' => $filter->grouped ? 'groups' : null] as $name => $value)
                @if ($value !== null)
                    <input type="hidden" name="{{ $name }}" value="{{ $value }}">
                @endif
            @endforeach
            @if ($nginx)
                <label>Status
                    <select name="status">
                        <option value="">Any</option>
                        @foreach (\Astrolab\Dashboard\LogFilter::STATUSES as $status)
                            <option @selected($filter->status === $status)>{{ $status }}</option>
                        @endforeach
                    </select>
                </label>
                <label class="grow">Path contains <input type="text" name="path" value="{{ $filter->path }}" maxlength="512"></label>
                <label>Slower than, seconds <input type="number" name="slow" value="{{ $filter->slow }}" min="0" step="0.001"></label>
            @else
                <fieldset>
                    <legend>Level</legend>
                    @foreach (array_unique([...\Astrolab\Dashboard\LogFilter::LEVELS, ...$filter->levels]) as $level)
                        <label><input type="checkbox" name="level[]" value="{{ $level }}" @checked(in_array($level, $filter->levels, true))> {{ $level }}</label>
                    @endforeach
                </fieldset>
            @endif
            <label class="grow">Search <input type="search" name="q" value="{{ $filter->search }}" maxlength="200"></label>
            <button type="submit">Show entries</button>
            @if ($filter->narrows())
                <a href="{{ $here(['range' => $filter->range->key] + ($filter->grouped ? ['view' => 'groups'] : [])) }}">Clear filters</a>
            @endif
        </form>

        @if ($filter->from !== null)
            <p><a class="chip" href="{{ $here(array_diff_key($filter->params(), ['from' => 1, 'to' => 1])) }}">{{ \Astrolab\Dashboard\Format::time($filter->from, $timezone, 'j M, H:i') }} to {{ \Astrolab\Dashboard\Format::time($filter->to, $timezone, 'j M, H:i') }}<span aria-hidden="true">×</span><span class="hidden">Show the whole range</span></a></p>
        @endif

        <div data-live-part>
            <x-astrolab::panel :panel="$chart" :title="$nginx ? 'Requests' : 'Entries by level'">
                <x-astrolab::result :data="$chart->data" />
            </x-astrolab::panel>

            <nav class="tabs" aria-label="How to show the entries">
                <a href="{{ $here(array_diff_key($filter->params(), ['view' => 1])) }}" @if (! $filter->grouped) aria-current="page" @endif>Entries</a>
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
        </div>
        <p class="note">Times are in {{ $timezone }}. Secrets are hidden by pattern matching; some may remain.</p>
    @endif
</x-astrolab::layout>
