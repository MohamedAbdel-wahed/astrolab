<x-astrolab::layout title="Nginx errors">
    <x-astrolab::head title="Nginx errors" />
    <section class="panel start">
        @if ($found === null)
            <p>Shows this nginx error log here. Put in the path of yours:</p>
            <pre>php artisan astrolab:nginx /var/log/nginx/error.log</pre>
        @else
            <p>Finds your nginx error log, asks you if it is the right one, then shows its errors here:</p>
            <pre>php artisan astrolab:nginx</pre>
            @if ($missing !== null)
                <x-astrolab::allow :missing="$missing" />
            @endif
        @endif
    </section>
</x-astrolab::layout>
