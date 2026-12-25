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
        <form class="workbench" method="get" action="{{ $here([]) }}" role="search" aria-label="Filter entries" data-filters data-split>
            @foreach (['range' => $filter->range->key, 'from' => $filter->from, 'to' => $filter->to, 'view' => $filter->grouped ? 'groups' : null] as $name => $value)
                @if ($value !== null)
                    <input type="hidden" name="{{ $name }}" value="{{ $value }}">
                @endif
            @endforeach

            <div class="middle">
            {{-- Stays in place while the entries move under it. --}}
            <div class="stay" data-stay>
                <x-astrolab::head :title="$label" :sub="$files" :range="$filter->range" :keep="$kept">
                    @if ($live)
                        <button type="button" class="live" data-live-toggle hidden>Pause updates</button>
                    @endif
                </x-astrolab::head>
                <div class="filters">
                    <label class="search"><span class="hidden">Search</span><x-astrolab::icon name="search" /><input type="search" name="q" value="{{ $filter->search }}" maxlength="200" placeholder="Search messages and details"></label>
                    <button type="submit">Search</button>
                </div>
                <div class="filters">
                    <fieldset class="choices">
                        <legend class="hidden">Level</legend>
                        @foreach ($choices as $choice)
                            <label class="choice k-{{ $choice['slot'] }}"><input type="checkbox" name="level[]" value="{{ $choice['name'] }}" @checked($choice['on'])><span><i aria-hidden="true"></i>{{ ucfirst($choice['name']) }}@if ($choice['count'] !== null) <b data-count="{{ $choice['name'] }}">{{ $choice['count'] }}</b>@endif</span></label>
                        @endforeach
                    </fieldset>
                </div>
                @if ($filter->narrows())
                    <p class="active">
                        @if ($filter->from !== null)
                            <a class="chip" href="{{ $here(array_diff_key($filter->params(), ['from' => 1, 'to' => 1])) }}">{{ \Astrolab\Dashboard\Format::time($filter->from, $timezone, 'j M, H:i') }} to {{ \Astrolab\Dashboard\Format::time($filter->to, $timezone, 'j M, H:i') }}<span aria-hidden="true">×</span><span class="hidden">Show the whole range</span></a>
                        @endif
                        <a href="{{ $plain }}">Clear filters</a>
                    </p>
                @endif

                <div data-live-part>
                @if ($days !== [])
                    <nav class="days" aria-label="Days">
                        @foreach ($days as $day)
                            <a href="{{ $day['url'] }}" title="{{ $day['total'] }} entries" @if ($day['on']) aria-current="true" @endif><b>{{ $day['day'] }}</b> <span>{{ $day['date'] }}</span><small @class(['bad' => $day['problems'] > 0])>{{ \Astrolab\Dashboard\Format::number($day['problems']) }} {{ $day['problems'] === 1 ? 'error' : 'errors' }}</small></a>
                        @endforeach
                    </nav>
                @endif
                @if ($days !== [])
                    <details class="fold" data-fold>
                        <summary>Chart</summary>
                @endif
                <x-astrolab::panel :panel="$chart" class="histogram" title="Entries by level">
                    <x-astrolab::result :data="$chart->data" quiet />
                </x-astrolab::panel>
                @if ($days !== [])
                    </details>
                @endif

                <nav class="tabs" aria-label="How to show the entries">
                    <a href="{{ $here(array_diff_key($filter->params(), ['view' => 1])) }}" @if (! $filter->grouped) aria-current="page" @endif>Newest first</a>
                    <a href="{{ $here(['view' => 'groups'] + $filter->params()) }}" @if ($filter->grouped) aria-current="page" @endif>Repeated</a>
                </nav>
                </div>
            </div>

            <div class="stream" data-live-part>
                @if ($closed !== null)
                    <section class="panel start">
                        <h2>The website may not read this log yet</h2>
                        <x-astrolab::allow :missing="$closed['missing']" :file="$closed['file']" />
                    </section>
                @endif
                <x-astrolab::panel :panel="$list" class="log">
                    @if ($list->status === 'ok')
                        @php($rows = $list->data[$filter->grouped ? 'groups' : 'entries'])
                        @if ($rows !== [])
                            <ul @class(['entries', 'calm' => $calm])>
                                @foreach (\Astrolab\Dashboard\LogPresenter::runs($rows, $filter->grouped) as $run)
                                    @if ($run['done'])
                                        <li>
                                            <details class="done">
                                                <summary><x-astrolab::icon name="done" />{{ count($run['rows']) }} marked as done</summary>
                                                <ul>
                                                    @foreach ($run['rows'] as $row)
                                                        <x-astrolab::line :row="$row" :grouped="$filter->grouped" />
                                                    @endforeach
                                                </ul>
                                            </details>
                                        </li>
                                    @else
                                        @foreach ($run['rows'] as $row)
                                            <x-astrolab::line :row="$row" :grouped="$filter->grouped" />
                                        @endforeach
                                    @endif
                                @endforeach
                            </ul>
                        @endif

                        @if (! $list->data['complete'] && ($rows === [] || ! $filter->grouped))
                            <p class="empty">{{ $rows === [] ? 'Nothing found' : 'Looked' }} back to {{ $list->data['reached'] ?: 'here' }}{{ $rows === [] ? '' : ' only' }}.
                                @if (! $filter->grouped && $list->data['older'])
                                    <a href="{{ $list->data['older'] }}">Keep looking</a>
                                @endif
                            </p>
                        @elseif ($rows === [] && $filter->page > 1)
                            <p class="empty">Nothing on this page. <a href="{{ $here($filter->params()) }}">Go to the first page</a></p>
                        @elseif ($rows === [])
                            <p class="empty">No entries {{ $filter->narrows() ? 'match these filters' : 'in this time range' }}.</p>
                        @else
                            <x-astrolab::pages :pages="$list->data['pages']" />
                        @endif
                        @if ($filter->grouped && ! $list->data['complete'] && $rows !== [])
                            <p class="note">Counted back to {{ $list->data['reached'] }} only. Choose a shorter range to count all of it.</p>
                        @endif
                        @if ($list->data['unreadable'])
                            <p class="note">{{ $list->data['unreadable'] }} lines belong to no entry and are not shown.</p>
                        @endif
                    @endif
                </x-astrolab::panel>

                <p class="note">Times are in {{ $timezone }}. Secrets are hidden by pattern matching; some may remain.</p>
            </div>
            </div>
            {{-- Filled by the script when an entry is opened; without it the entry is a page of its own. --}}
            <aside class="reader" data-reader aria-label="Log entry" tabindex="-1" hidden></aside>
        </form>
    @endif
</x-astrolab::layout>
