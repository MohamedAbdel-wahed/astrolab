<x-astrolab::layout title="Nginx errors">
    <x-astrolab::head title="Nginx errors" />
    <section class="panel start">
        @if ($found === null)
            <p>Shows this nginx error log here. Put in the path of yours:</p>
            <pre>php artisan astrolab:nginx /var/log/nginx/error.log</pre>
        @else
            <p>Shows the errors from <code>{{ $found['file'] }}</code> here{{ $found['own'] ? '' : ', other sites’ errors in it too' }}:</p>
            <pre>php artisan astrolab:nginx</pre>
            @if ($missing !== null)
                <x-astrolab::allow :missing="$missing" />
            @endif
        @endif
    </section>
</x-astrolab::layout>
