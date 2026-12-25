<x-astrolab::layout title="Nginx errors">
    <x-astrolab::head title="Nginx errors" />
    <section class="panel start">
        <h2>Add nginx’s error log</h2>
        <p>It says why a request failed before it reached Laravel: a 502, a timeout, an upload that was too large. Laravel’s own log cannot know of those.</p>
        @if ($found === null)
            <p>Its place was not found from here. Name it, in the application’s folder on the server:</p>
            <pre>php artisan astrolab:nginx /var/log/nginx/error.log</pre>
        @else
            <ol class="steps">
                <li>
                    <h3>Turn it on</h3>
                    <p>Your log is probably <code>{{ $found['file'] }}</code>. Astrolab has only looked for it: it is not shown yet.@if (! $found['own']) Other sites on this server may write there too, so their errors would be shown as well.@endif</p>
                    <p>To show it here, run this in the application’s folder on the server. It asks first, then saves the log’s place in <code>.env</code>, which the website itself may not change. Nginx stays as it is:</p>
                    <pre>php artisan astrolab:nginx</pre>
                </li>
                <li>
                    <h3>Let the website read it</h3>
                    @if ($missing === null)
                        <p class="fine"><x-astrolab::icon name="done" />Nothing to do: the website may read it already.</p>
                    @else
                        <x-astrolab::allow :missing="$missing" />
                    @endif
                </li>
            </ol>
        @endif
        <p>Then reload this page.</p>
    </section>
</x-astrolab::layout>
