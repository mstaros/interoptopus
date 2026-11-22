{%- if docs %}
{{ docs }}
{%- endif %}
{{ _fns_decorators_all }}
{{ visibility }} static {{ name }}{% if optional_result %}?{% endif %} {{ method_name }}({% for arg in args %}{{arg.ty}} {{arg.name}}{% if not loop.last %}, {% endif %}{% endfor %})
{
    var self = new {{ name }}();
{%- if optional_result %}
    var {{ optional_result }} = Interop.{{ interop_name }}({% for arg in args %}{% if arg.is_ref %}ref {% endif %}{{arg.name}}{% if not loop.last %}, {% endif %}{% endfor %}).AsOk();
    if ({{ optional_result }}.IsNone)
    {
        self.Dispose();
        return null;
    }
    self.__handle.Initialize({{ optional_result }}.AsSome());
{%- else %}
    self.__handle.Initialize(Interop.{{ interop_name }}({% for arg in args %}{% if arg.is_ref %}ref {% endif %}{{arg.name}}{% if not loop.last %}, {% endif %}{% endfor %}){% if needs_asok %}.AsOk(){% endif %});
{%- endif %}
    return self;
}
