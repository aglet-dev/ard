(comment) @comment
(template_declaration
  [(class_specifier) (struct_specifier) (union_specifier) (function_definition)
   (declaration) (alias_declaration) (concept_definition) (template_declaration)] @inner) @outer

(namespace_definition name: (_) @name) @symbol.namespace
(function_definition declarator: (_) @declarator) @symbol.function
; A prototype or a variable, which the declarator tells.
(declaration declarator: (_) @declarator) @symbol.variable
; A method, a constant or a field.
(field_declaration declarator: (_) @declarator) @symbol.method
(class_specifier name: (_) @name body: (_)) @symbol.class
(struct_specifier name: (_) @name body: (_)) @symbol.struct
(union_specifier name: (_) @name body: (_)) @symbol.union
(enum_specifier name: (_) @name body: (_)) @symbol.enum
(concept_definition name: (_) @name) @symbol.concept
(alias_declaration name: (_) @name) @symbol.type
(type_definition type: (_ body: (_) @body) declarator: (_) @declarator) @symbol.type
(type_definition declarator: (_) @declarator) @symbol.type
(preproc_def name: (_) @name value: (_)) @symbol.macro
(preproc_function_def name: (_) @name) @symbol.macro
